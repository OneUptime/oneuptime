import LogScrubAction from "../Log/LogScrubAction";
import LogScrubField from "../Log/LogScrubField";
import LogScrubPatternType from "../Log/LogScrubPatternType";
import TraceScrubAction from "../Trace/TraceScrubAction";
import TraceScrubField from "../Trace/TraceScrubField";
import TraceScrubPatternType from "../Trace/TraceScrubPatternType";
import {
  foldDigits,
  hasDigitBeyondAscii,
} from "../../Utils/DataSecurity/DigitReadings";
import {
  foldFullwidthForms,
  holdsFullwidthFormOfANumber,
  holdsFullwidthLettersOfAValue,
} from "../../Utils/DataSecurity/FullwidthForms";
import PercentDecodedText from "../../Utils/DataSecurity/PercentDecodedText";
import PlusAsSpaceText from "../../Utils/DataSecurity/PlusAsSpaceText";
import {
  mergeRanges,
  ReadingNeeds,
  TextRange,
  TextReading,
  TextReadings,
} from "../../Utils/DataSecurity/TextReadings";
import {
  placeRangesOnNumbers,
  placeRangesOnStrings,
  readStoredText,
  StoredText,
} from "../../Utils/Telemetry/ScrubStoredText";
import LinearRegExp from "../../Utils/LinearRegExp/LinearRegExp";
import {
  getLinearRegExp,
  LinearRegExpHandle,
} from "../../Utils/LinearRegExp/PatternCache";
import {
  PatternProblemError,
  PatternWorkLimitError,
} from "../../Utils/LinearRegExp/PatternProblem";
import {
  getStoppedPatternQuestions,
  patternWorkRefusesQuestions,
} from "../../Utils/LinearRegExp/PatternWork";
import {
  SCRUB_HASH_TOKEN_HEX_LENGTH,
  SCRUB_HASH_TOKEN_PREFIX,
  SCRUB_HASH_TOKEN_SUFFIX,
} from "./ScrubHashTokenFormat";
import {
  readScrubRuleKeys,
  SCRUB_RULE_NAMED_KEYS_PATTERN_TYPE,
} from "./ScrubRuleKeys";

/*
 * WHAT A LOG OR TRACE SCRUB RULE STARTS WITH, AND WHAT MAKES ONE SCRUB
 * NOTHING.
 *
 * Shared by the models (their column defaults), the server's save-time check
 * (Server/Utils/ScrubRuleValidation.ts), the ingest engines
 * (App/FeatureSet/Telemetry/Services/LogScrubRuleService.ts and
 * TraceScrubRuleService.ts) and the dashboard's create forms, so the four can
 * never disagree on what a rule does.
 *
 * The bug this file is the fix for: a "Custom Regex" rule could be saved with
 * an empty pattern, or one that does not compile. Ingest skips such a rule
 * (it has nothing to match with), so the rule looked active in the rules
 * table while the personal data it was made for was stored in the clear. A
 * rule is now refused unless ingest can actually use it, and the rules table
 * flags the ones saved before that.
 */

// The pattern type whose matches are found with the rule's own regex.
export const SCRUB_RULE_CUSTOM_PATTERN_TYPE: string =
  LogScrubPatternType.Custom;

/*
 * The pattern type that scrubs the whole value of an attribute whose key
 * looks sensitive (password, token, ...). It reads attribute keys, so a
 * rule's fields-to-scrub choice does not apply to it: logs scrub attributes,
 * spans their attributes, event attributes and link attributes - and the
 * keys inside a list or map value too (Utils/Telemetry/ScrubNestedValues).
 */
export const SCRUB_RULE_SENSITIVE_KEYS_PATTERN_TYPE: string =
  LogScrubPatternType.SensitiveKeys;

/*
 * The flags ingest compiles a custom pattern with: every match in the text,
 * case-sensitive.
 */
export const SCRUB_RULE_REGEX_FLAGS: string = "g";

/*
 * WHAT INGEST SCRUBS WITH.
 *
 * A rule's pattern, compiled: a custom pattern - written by the project's
 * people and run over every record the project sends, on ingest that every
 * project shares - runs on the linear-time matcher (Utils/LinearRegExp), so
 * no pattern can make one record take time out of proportion to its length;
 * a built-in pattern (email, credit card, ...) is OneUptime's own and keeps
 * JavaScript's RegExp.
 */
export interface ScrubRegExp {
  readonly source: string;
  readonly flags: string;
  // Whether the text holds a match: a sensitive-keys rule reads keys so.
  test(text: string): boolean;
  // Every match replaced by what `replacer` returns for it.
  replace(text: string, replacer: (matchedText: string) => string): string;
  /*
   * Where every match is, as replace finds them: [start, end) pairs, left
   * to right. Where replace scrubs the whole value - the work allowance is
   * spent - this answers one match over the whole text; a pattern that
   * cannot run matches nothing. For a text a rule must replace inside of
   * with care: the JSON text of a list or a map
   * (Utils/Telemetry/ScrubJsonText.ts).
   */
  matchRanges(text: string): Array<[number, number]>;
  /*
   * A match as the reading it was found in reads it, for what Mask and
   * Hash make of it (Server/Utils/Telemetry/ScrubAction): a custom
   * pattern's, found only once a "+" is read as the space a URL's query
   * string writes it for (#11199), as it reads so. None for a pattern
   * whose every match reads as it is written (readScrubMatch).
   */
  readMatch?(matchedText: string): string;
  /*
   * The pattern as it reads the texts of a value held under a key (#11383):
   * a Phone Number or SSN rule's, whose type Data Security also finds by a
   * field's name - a national number alone under `user.phone`, nine digits
   * under `customer.ssn` - and inside a list or a map as the JSON text the
   * table stores it as. `key`: the field's name, an attribute's key as
   * Data Security names its location; `value`: what the key holds - a text,
   * a number (read as its text), or a list or a map whose texts the engine
   * reads one by one. The pattern itself when the key and the value change
   * nothing it finds - and an engine reads a number only where they do. None
   * for a pattern that reads a text alone, whatever holds it
   * (scrubRegExpUnderKey).
   */
  underKey?(key: string, value: unknown): ScrubRegExp;
  /*
   * Of a pattern a list or a map under a key is read with (underKey): how
   * it reads a number inside that value, as JSON writes it (#11500) - what
   * Data Security finds on the number's characters in the value's JSON
   * text, beside a word or under the key that names it: 2012345678 in
   * [{"system":"phone","value":2012345678}]. A number it finds anything in
   * is written as the rule's text, as one alone under its key is. None when
   * the value holds no number the rule hides: its numbers stay numbers.
   */
  readonly numbersInside?: ScrubRegExp | undefined;
}

/*
 * A rule's pattern as it reads the texts of a value held under `key`
 * (ScrubRegExp.underKey, #11383): what an engine reads an attribute's texts
 * with - a log's, a span's, an event's, an exception's, a session
 * replay's, a metric point's - and the pattern itself for a text no key
 * holds, or a pattern that reads a text alone.
 */
export function scrubRegExpUnderKey(
  regex: ScrubRegExp,
  key: string | null | undefined,
  value: unknown,
): ScrubRegExp {
  return regex.underKey && key ? regex.underKey(key, value) : regex;
}

/*
 * A rule's pattern as it reads a value held under any of several keys
 * (#11501): a session replay's form field, whose typed value is recorded
 * under `value` or as an input event's text, while what names it sits
 * beside it - `name="phone"`, `type="tel"`, `autocomplete="postal-code"`.
 * Each is read as the value's key, and what any of them finds is hidden;
 * the pattern itself where none changes what it finds.
 */
export function scrubRegExpUnderKeys(
  regex: ScrubRegExp,
  keys: ReadonlyArray<string | null | undefined>,
  value: unknown,
): ScrubRegExp {
  const read: Array<ScrubRegExp> = [];

  for (const key of keys) {
    const underKey: ScrubRegExp = scrubRegExpUnderKey(regex, key, value);

    if (underKey !== regex) {
      read.push(underKey);
    }
  }

  if (read.length === 0) {
    return regex;
  }

  if (read.length === 1) {
    return read[0]!;
  }

  return scrubRegExpFromRanges({
    source: regex.source,
    flags: regex.flags,
    findRanges: (text: string): Array<[number, number]> => {
      const found: Array<TextRange> = [];

      for (const pattern of read) {
        found.push(...pattern.matchRanges(text));
      }

      return mergeRanges(found);
    },
  });
}

/*
 * A match of a rule's pattern as the reading it was found in reads it
 * (ScrubRegExp.readMatch), or as it is written when the pattern says
 * nothing of its readings.
 */
export function readScrubMatch(
  regex: ScrubRegExp | null | undefined,
  matchedText: string,
): string {
  return regex?.readMatch ? regex.readMatch(matchedText) : matchedText;
}

/*
 * A custom pattern, kept by its handle: a project's rules are kept for a
 * minute between batches, and their compiled patterns stay in the matcher's
 * bounded cache (LinearRegExpHandle), compiled again when it has dropped
 * them.
 */
class CustomScrubRegExp implements ScrubRegExp {
  public readonly source: string;
  public readonly flags: string;
  private readonly handle: LinearRegExpHandle;

  public constructor(handle: LinearRegExpHandle) {
    this.handle = handle;
    this.source = handle.source;
    this.flags = handle.flags;
  }

  public test(text: string): boolean {
    if (patternWorkRefusesQuestions(text)) {
      // The batch's work allowance is spent: taken as holding, as below.
      return true;
    }

    try {
      return this.handle.get().test(text);
    } catch (error: unknown) {
      if (error instanceof PatternWorkLimitError) {
        // Taken as holding what the rule scrubs, as replace does.
        return true;
      }

      // A pattern that cannot run holds nothing: the rule scrubs nothing.
      return false;
    }
  }

  public replace(
    text: string,
    replacer: (matchedText: string) => string,
  ): string {
    if (patternWorkRefusesQuestions(text)) {
      /*
       * The batch's work allowance is spent
       * (Utils/LinearRegExp/PatternWork.ts): the whole value is scrubbed,
       * as below, without looking the pattern up.
       */
      return replacer(text);
    }

    let pattern: LinearRegExp;

    try {
      pattern = this.handle.get();
    } catch (error: unknown) {
      if (error instanceof PatternWorkLimitError) {
        /*
         * Not compiled: the batch's work allowance is spent
         * (Utils/LinearRegExp/PatternWork.ts). Rather than store what the
         * rule was written to hide, the whole value is scrubbed.
         */
        return replacer(text);
      }

      /*
       * Not a pattern that can run - one saved before such patterns were
       * refused: the rule scrubs nothing, as one whose pattern does not
       * compile always has (doesScrubRuleScrubNothing).
       */
      return text;
    }

    try {
      return pattern.replace(text, replacer);
    } catch (error: unknown) {
      if (error instanceof PatternWorkLimitError) {
        /*
         * Finding every match would take more work than the value - or what
         * is left of the batch's allowance - allows: rather than store what
         * the rule was written to hide, the whole value is scrubbed.
         */
        return replacer(text);
      }

      throw error;
    }
  }

  // As replace finds them, and failing as it does: see ScrubRegExp.
  public matchRanges(text: string): Array<[number, number]> {
    // What replace scrubs whole, this answers as one match over it.
    const wholeText: Array<[number, number]> = [[0, text.length]];

    if (patternWorkRefusesQuestions(text)) {
      return wholeText;
    }

    let pattern: LinearRegExp;

    try {
      pattern = this.handle.get();
    } catch (error: unknown) {
      if (error instanceof PatternWorkLimitError) {
        return wholeText;
      }

      // Not a pattern that can run: it matches nothing, as replace says.
      return [];
    }

    try {
      return pattern.matchRanges(text);
    } catch (error: unknown) {
      if (error instanceof PatternWorkLimitError) {
        return wholeText;
      }

      throw error;
    }
  }
}

class BuiltInScrubRegExp implements ScrubRegExp {
  public readonly source: string;
  public readonly flags: string;
  private readonly regex: RegExp;

  public constructor(regex: RegExp) {
    // An instance of its own, so lastIndex is never shared.
    this.regex = new RegExp(regex.source, regex.flags);
    this.source = regex.source;
    this.flags = regex.flags;
  }

  public test(text: string): boolean {
    this.regex.lastIndex = 0;
    const matches: boolean = this.regex.test(text);
    this.regex.lastIndex = 0;
    return matches;
  }

  public replace(
    text: string,
    replacer: (matchedText: string) => string,
  ): string {
    this.regex.lastIndex = 0;
    return text.replace(this.regex, (matchedText: string): string => {
      return replacer(matchedText);
    });
  }

  /*
   * As String.prototype.replace finds them: every match of a global
   * pattern, one code unit on after an empty one, or the first match of
   * one that is not global.
   */
  public matchRanges(text: string): Array<[number, number]> {
    const ranges: Array<[number, number]> = [];

    this.regex.lastIndex = 0;

    for (
      let match: RegExpExecArray | null = this.regex.exec(text);
      match !== null;
      match = this.regex.global ? this.regex.exec(text) : null
    ) {
      const start: number = match.index;
      const end: number = start + match[0].length;

      ranges.push([start, end]);

      if (end === start) {
        this.regex.lastIndex = end + 1;
      }
    }

    this.regex.lastIndex = 0;

    return ranges;
  }
}

/*
 * A built-in pattern whose matches code finds rather than one regular
 * expression: the IP Address pattern, whose candidates Data Security's own
 * detectors find and judge (Utils/Telemetry/ScrubIpAddress.ts). Every
 * method reads the same ranges, so replace, matchRanges and test never
 * disagree on what is a match.
 */
class RangesScrubRegExp implements ScrubRegExp {
  public readonly source: string;
  public readonly flags: string;
  public readonly numbersInside: ScrubRegExp | undefined;
  private readonly findRanges: (text: string) => Array<[number, number]>;
  private readonly findRangesUnderKey: FindRangesUnderKey | undefined;

  public constructor(data: {
    source: string;
    flags: string;
    findRanges: (text: string) => Array<[number, number]>;
    findRangesUnderKey?: FindRangesUnderKey | undefined;
    numbersInside?: ScrubRegExp | undefined;
  }) {
    this.source = data.source;
    this.flags = data.flags;
    this.findRanges = data.findRanges;
    this.findRangesUnderKey = data.findRangesUnderKey;
    this.numbersInside = data.numbersInside;
  }

  // See ScrubRegExp.underKey: this, when the key and the value change nothing.
  public underKey(key: string, value: unknown): ScrubRegExp {
    const found: FoundUnderKey | null = this.findRangesUnderKey
      ? this.findRangesUnderKey(key, value)
      : null;

    if (!found) {
      return this;
    }

    return new RangesScrubRegExp({
      source: this.source,
      flags: this.flags,
      findRanges: found.findRanges,
      numbersInside: found.findNumberRanges
        ? new RangesScrubRegExp({
            source: this.source,
            flags: this.flags,
            findRanges: found.findNumberRanges,
          })
        : undefined,
    });
  }

  public test(text: string): boolean {
    return this.findRanges(text).length > 0;
  }

  public replace(
    text: string,
    replacer: (matchedText: string) => string,
  ): string {
    const ranges: Array<[number, number]> = this.findRanges(text);

    if (ranges.length === 0) {
      return text;
    }

    const pieces: Array<string> = [];
    let copiedUpTo: number = 0;

    for (const [start, end] of ranges) {
      pieces.push(
        text.slice(copiedUpTo, start),
        replacer(text.slice(start, end)),
      );
      copiedUpTo = end;
    }

    pieces.push(text.slice(copiedUpTo));

    return pieces.join("");
  }

  public matchRanges(text: string): Array<[number, number]> {
    return this.findRanges(text);
  }
}

/*
 * A built-in pattern, which OneUptime wrote, as ingest scrubs with it.
 * Never pass a pattern a project wrote here: compileScrubRuleCustomRegex is
 * for those.
 */
export function scrubRegExpFromBuiltIn(regex: RegExp): ScrubRegExp {
  return new BuiltInScrubRegExp(regex);
}

/*
 * How a built-in pattern finds its matches in a value held under a key
 * (ScrubRegExp.underKey, #11383): in each of its texts, and in each number
 * inside it, as JSON writes it, where it hides any (#11500).
 */
export interface FoundUnderKey {
  findRanges: (text: string) => Array<[number, number]>;
  findNumberRanges?:
    | ((numberText: string) => Array<[number, number]>)
    | undefined;
}

/*
 * How a built-in pattern finds its matches in the texts of a value held
 * under a key (ScrubRegExp.underKey, #11383): a finder of its own for
 * them, or null when the key and the value change nothing it finds.
 */
export type FindRangesUnderKey = (
  key: string,
  value: unknown,
) => FoundUnderKey | null;

/*
 * A built-in pattern whose matches `findRanges` finds: [start, end) pairs,
 * left to right, none overlapping. `source` and `flags` say what it finds,
 * as a RegExp's would. `findRangesUnderKey`: how it finds them in a value
 * held under a key, for a pattern that reads the key too (#11383).
 * OneUptime's own code only: like scrubRegExpFromBuiltIn, never for a
 * pattern a project wrote.
 */
export function scrubRegExpFromRanges(data: {
  source: string;
  flags: string;
  findRanges: (text: string) => Array<[number, number]>;
  findRangesUnderKey?: FindRangesUnderKey | undefined;
}): ScrubRegExp {
  return new RangesScrubRegExp(data);
}

/*
 * THE BUILT-IN PATTERNS' VALUE MATCHERS, WRITTEN ONCE (#10433).
 *
 * What an Email, Credit Card, SSN or Phone Number rule's own pattern finds
 * in a value. A rule hides these and, beside them, what Data Security's
 * detectors call that type (Utils/Telemetry/ScrubBuiltInPatterns.ts: #10935
 * and #10960 for emails and cards, #11025 and #11030 for phone and Social
 * Security numbers) - the code every place a rule runs compiles it with:
 * the log and trace engines (App/FeatureSet/Telemetry/Services/
 * LogScrubRuleService.ts, TraceScrubRuleService.ts), and the lookup of
 * what reads a value a rule would hide (Utils/Telemetry/
 * ScrubRuleFieldReads), so the answer is what ingest does. Each is used
 * through scrubRegExpFromBuiltIn, which gives every use its own lastIndex.
 *
 * IP Address is not here: its matches are what Data Security's own
 * detectors call an IP address (Utils/Telemetry/ScrubIpAddress, #10393).
 */
export const SCRUB_RULE_BUILT_IN_PATTERNS: Readonly<Record<string, RegExp>> = {
  /*
   * Each part of the address is length-bounded to the sizes RFC 5321
   * allows (local part 64, domain 253, final label 63), so finding
   * addresses in a log body or a span attribute stays in line with its
   * length however long it is - this runs over every ingested record of a
   * project with an email scrub rule.
   */
  [LogScrubPatternType.Email]:
    /[a-zA-Z0-9._%+-]{1,64}@[a-zA-Z0-9.-]{1,253}\.[a-zA-Z]{2,63}/g,
  [LogScrubPatternType.CreditCard]: /\b(?:\d{4}[-\s]?){3}\d{4}\b/g,
  [LogScrubPatternType.SSN]: /\b\d{3}-\d{2}-\d{4}\b/g,
  [LogScrubPatternType.PhoneNumber]:
    /\b(?:\+?1[-.\s]?)?\(?\d{3}\)?[-.\s]?\d{3}[-.\s]?\d{4}\b/g,
};

/*
 * The attribute-KEY denylist of a Sensitive Attribute Keys rule: matched
 * against an attribute's key, and the keys inside a list, a map or a JSON
 * text, case-insensitively; on a hit the whole value is hidden. The engines
 * keep a copy each (SENSITIVE_KEY_REGEX), which TelemetryScrubCoverage.test
 * reads from their source and holds to this one.
 */
export const SCRUB_RULE_SENSITIVE_KEY_REGEX: RegExp =
  /(password|passwd|pwd|secret|token|api[._-]?key|access[._-]?key|private[._-]?key|client[._-]?secret|authorization|auth[._-]?header|cookie|session[._-]?id|credit[._-]?card|card[._-]?number|ssn|csrf|xsrf)/i;

/*
 * The data type each built-in pattern type finds. Log and trace rules share
 * them. Postal Code and Coordinates read the words and the key a value
 * needs, as Data Security does (#11502): a Custom Regex rule of the type's
 * shapes kept a ZIP code beside "zip" and a lone coordinate under
 * `location.lat`.
 */
export const DATA_TYPE_OF_SCRUB_PATTERN_TYPE: Readonly<Record<string, string>> =
  {
    [LogScrubPatternType.Email]: "email-address",
    [LogScrubPatternType.CreditCard]: "credit-card-number",
    [LogScrubPatternType.SSN]: "us-ssn",
    [LogScrubPatternType.PhoneNumber]: "phone-number",
    [LogScrubPatternType.IPAddress]: "ip-address",
    [LogScrubPatternType.PostalCode]: "postal-code",
    [LogScrubPatternType.Coordinates]: "geolocation",
  };

export const LOG_SCRUB_PATTERN_TYPES: ReadonlyArray<string> =
  Object.values(LogScrubPatternType);

export const TRACE_SCRUB_PATTERN_TYPES: ReadonlyArray<string> = Object.values(
  TraceScrubPatternType,
);

export const LOG_SCRUB_FIELDS: ReadonlyArray<string> =
  Object.values(LogScrubField);

export const TRACE_SCRUB_FIELDS: ReadonlyArray<string> =
  Object.values(TraceScrubField);

export interface ScrubRuleDefaults {
  scrubAction: string;
  fieldsToScrub: string;
  isEnabled: boolean;
}

/*
 * What a new rule does when its creator leaves these alone: replace every
 * match with [REDACTED], wherever in the record it is, from the moment it is
 * saved. The models' column defaults (TableColumn and the database's own),
 * the API schema and the dashboard form all read them from here.
 */
export const LOG_SCRUB_RULE_DEFAULTS: ScrubRuleDefaults = {
  scrubAction: LogScrubAction.Redact,
  fieldsToScrub: LogScrubField.Both,
  isEnabled: true,
};

export const TRACE_SCRUB_RULE_DEFAULTS: ScrubRuleDefaults = {
  scrubAction: TraceScrubAction.Redact,
  fieldsToScrub: TraceScrubField.All,
  isEnabled: true,
};

export enum ScrubRuleCustomRegexProblem {
  // No pattern at all, or only spaces.
  Missing = "Missing",
  // Not a regular expression the engine can compile.
  Invalid = "Invalid",
  /*
   * A regular expression, but one the linear-time matcher cannot run: it
   * refers back to what a group matched (\1, \k<name>), or it is too
   * large.
   */
  CannotRun = "CannotRun",
  /*
   * Compiles, but matches empty text - "\d*", "(secret)?" - so a global
   * replace puts the rule's replacement between every character of every
   * record it reads.
   */
  MatchesEmptyText = "MatchesEmptyText",
}

export interface ScrubRuleCustomRegexCheck {
  problem: ScrubRuleCustomRegexProblem;
  // For an Invalid pattern: what the regular expression engine said.
  reason?: string | undefined;
  // For a pattern that cannot run: why (PatternProblem.ts).
  cannotRunReason?: PatternProblemError["reason"] | undefined;
}

// "Invalid regular expression: /(/g: Unterminated group" -> its last part.
const REGEX_SYNTAX_ERROR_PREFIX: RegExp =
  /^Invalid regular expression: \/[\s\S]*\/[a-z]*: /;

/**
 * What the regular expression engine says is wrong with a pattern, without
 * the pattern repeated in front of it: "Unterminated group".
 */
export function getRegexSyntaxErrorReason(error: unknown): string {
  const message: string =
    error instanceof Error ? error.message : String(error || "");

  return message.replace(REGEX_SYNTAX_ERROR_PREFIX, "").trim() || message;
}

/*
 * The readings a custom pattern runs in beside the text as written - and
 * a metric pipeline rule's Matches Regex filter, where the rule hides what
 * it matches (Server/Utils/Telemetry/MetricPipelineEngine): every reading
 * Data Security's detectors read a value in.
 */
export const CUSTOM_PATTERN_READINGS: ReadingNeeds = {
  readsPercentEncoded: true,
  readsDigitsOfEveryScript: true,
  readsPlusAsSpace: true,
  readsFullwidthForms: true,
  readsFullwidthLetters: true,
};

/*
 * Whether a text may read otherwise than as written, in a way a custom
 * pattern reads it: an escape, a "+", a digit beyond ASCII, a number's
 * fullwidth sign or separator or another dash between two digits, or some
 * of a value typed in fullwidth letters. Nearly no text does, and is read
 * as written alone.
 */
export function mayReadOtherwise(text: string): boolean {
  let hasNonAscii: boolean = false;

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code === 0x25 || code === 0x2b) {
      return true;
    }

    if (code >= 0x0660) {
      hasNonAscii = true;
    }
  }

  if (!hasNonAscii) {
    return false;
  }

  return (
    hasDigitBeyondAscii(text) ||
    holdsFullwidthFormOfANumber(text) ||
    holdsFullwidthLettersOfAValue(text)
  );
}

/*
 * A CUSTOM PATTERN, IN EVERY READING OF A VALUE (#11031, #11033, #11199,
 * #11115).
 *
 * A Custom Regex rule - one a person wrote, or the one "Scrub it" makes
 * from a data type's own patterns (TelemetryScrubCoverage's
 * buildScrubPatternForDataType) - finds its pattern in the text as it is
 * written, and in the readings Data Security's detectors read it in
 * (Utils/DataSecurity/TextReadings): with its percent-escapes read, so a
 * redirect's token after an encoded "=" (%3Dghp_...) or an AWS secret
 * whose "/" is %2F is hidden; as a URL's query string reads it, a "+"
 * between two characters of a value the space a form writes it for, so an
 * IBAN typed in its groups into a form - iban=DE44+5001+0517+5407+3249+31 -
 * is hidden too, as one with %20 between its groups was; with every
 * script's digits read by their values, so an IBAN or a national ID
 * number in Arabic-Indic or fullwidth digits is; and with a number's
 * fullwidth signs and separators read as ASCII, so a CPF typed wholly in
 * fullwidth, ４７１．３９２．８６５－８２, is too (#11115), and one whose
 * groups are set apart by another dash, 471.392.865–82; and with the
 * fullwidth ASCII block read as ASCII, so an IBAN typed in fullwidth
 * letters, ＧＢ８２ ＷＥＳＴ …, is too (#11385). Each match is placed on the
 * characters the text writes it with, escapes and "+"s and fullwidth forms
 * and all, and what two readings share is one match. So a finding the
 * detectors make in a reading, the rule made from their patterns hides
 * there.
 *
 * A text with no escape, no "+", no digit beyond ASCII, no fullwidth form
 * beside a digit, no other dash between two and no value typed in
 * fullwidth letters - nearly every one - has no other reading, and is read
 * exactly as before (mayReadOtherwise). A match of no text in another
 * reading hides nothing, and is left out.
 */
class ReadingsScrubRegExp implements ScrubRegExp {
  public readonly source: string;
  public readonly flags: string;
  private readonly written: ScrubRegExp;

  public constructor(written: ScrubRegExp) {
    this.written = written;
    this.source = written.source;
    this.flags = written.flags;
  }

  // The text's readings, the text as written first: one when it has no other.
  private static readingsOf(text: string): Array<TextReading> | null {
    if (!mayReadOtherwise(text)) {
      return null;
    }

    const readings: Array<TextReading> = new TextReadings(text).readingsFor(
      CUSTOM_PATTERN_READINGS,
    );

    return readings.length > 1 ? readings : null;
  }

  public test(text: string): boolean {
    if (this.written.test(text)) {
      return true;
    }

    return ReadingsScrubRegExp.readingsOf(text) !== null
      ? this.matchRanges(text).length > 0
      : false;
  }

  public replace(
    text: string,
    replacer: (matchedText: string) => string,
  ): string {
    if (ReadingsScrubRegExp.readingsOf(text) === null) {
      return this.written.replace(text, replacer);
    }

    const ranges: Array<[number, number]> = this.matchRanges(text);
    const pieces: Array<string> = [];
    let copiedUpTo: number = 0;

    for (const [start, end] of ranges) {
      pieces.push(
        text.slice(copiedUpTo, start),
        replacer(text.slice(start, end)),
      );
      copiedUpTo = end;
    }

    pieces.push(text.slice(copiedUpTo));

    return pieces.join("");
  }

  public matchRanges(text: string): Array<[number, number]> {
    const readings: Array<TextReading> | null =
      ReadingsScrubRegExp.readingsOf(text);

    if (readings === null) {
      return this.written.matchRanges(text);
    }

    const found: Array<TextRange> = [];

    for (const reading of readings) {
      for (const [start, end] of this.written.matchRanges(reading.text)) {
        if (end > start) {
          found.push([reading.toWritten(start), reading.toWritten(end)]);
        }
      }
    }

    return mergeRanges(found);
  }

  /*
   * A list or a map read as the JSON text the table stores it as (#11502):
   * what the pattern finds there is hidden in the texts and the numbers
   * that hold it, as it is in the same value sent as a JSON text
   * (Utils/Telemetry/ScrubJsonText) - beside what it finds in each text
   * alone, as before. Data Security reads that JSON text, so a pattern
   * whose words sit in a map's key - Scrub It's for a card's security
   * code, "cvv": "123", for a secret assigned to a key, "api_key": "..." -
   * found what the rule, reading each text alone, kept. A key is never
   * changed. Any other value - a text, a number - is read as it always is.
   */
  public underKey(_key: string, value: unknown): ScrubRegExp {
    const stored: StoredText | null = readStoredText(value);

    /*
     * Where the pattern cannot answer for the JSON text - the batch's work
     * allowance is spent, or the question stops at its limit - it would be
     * taken as holding the whole text, numbers and all: each text is read
     * alone then, as before, and scrubbed whole, its numbers kept.
     */
    if (!stored || patternWorkRefusesQuestions(stored.text)) {
      return this;
    }

    const stoppedBefore: number = getStoppedPatternQuestions();
    const found: Array<TextRange> = this.matchRanges(stored.text).filter(
      ([start, end]: TextRange): boolean => {
        return end > start;
      },
    );

    if (found.length === 0 || getStoppedPatternQuestions() !== stoppedBefore) {
      return this;
    }

    const placed: Map<string, Array<TextRange>> = placeRangesOnStrings(
      stored,
      found,
    );
    const onNumbers: Map<string, Array<TextRange>> = placeRangesOnNumbers(
      stored,
      found,
    );

    if (placed.size === 0 && onNumbers.size === 0) {
      return this;
    }

    for (const [keyText, keyRanges] of placed.entries()) {
      if (keyRanges.length > 1) {
        placed.set(keyText, mergeRanges(keyRanges));
      }
    }

    return new PlacedScrubRegExp({
      base: this,
      placed,
      numbersInside:
        onNumbers.size > 0
          ? scrubRegExpFromRanges({
              source: this.source,
              flags: this.flags,
              findRanges: (numberText: string): Array<[number, number]> => {
                return mergeRanges(onNumbers.get(numberText) || []);
              },
            })
          : undefined,
    });
  }

  // Whether the pattern, as written, finds the whole of a text as one match.
  private matchesWhole(text: string): boolean {
    return this.written
      .matchRanges(text)
      .some(([start, end]: [number, number]): boolean => {
        return start === 0 && end === text.length;
      });
  }

  /*
   * A match as the reading it was found in reads it (#11199), for Mask and
   * Hash: as written - ScrubAction reads its escapes and every script's
   * digits, as it always has - unless the pattern finds it whole only with
   * its "+"s read as the spaces a query string writes them for: then as it
   * reads so, DE44+5001+0517+... as DE44 5001 0517 ..., so its mask is the
   * value's and its token the one the value written plainly has. A "+" the
   * pattern matches as written - a base64 key's, jane+news@example.com's -
   * is the value's own, and stays. The match is read alone, so a pattern
   * that needs the text around it (a look-behind's words) reads it as
   * written. A match found only with its fullwidth forms read
   * (４７１．３９２．８６５－８２) reads as written here: ScrubAction reads its
   * forms as it reads its digits.
   */
  public readMatch(matchedText: string): string {
    // A "+" written, or escaped as a URL inside a query string writes one (%2B).
    const decoded: string = PercentDecodedText.readableOf(matchedText);

    if (decoded.indexOf("+") === -1) {
      return matchedText;
    }

    for (const reading of new Set<string>([
      matchedText,
      decoded,
      foldDigits(matchedText),
      foldDigits(decoded),
      foldFullwidthForms(foldDigits(matchedText)),
      foldFullwidthForms(foldDigits(decoded)),
    ])) {
      if (this.matchesWhole(reading)) {
        return matchedText;
      }
    }

    const spaced: string = PlusAsSpaceText.readableOf(matchedText);

    if (spaced === decoded) {
      return matchedText;
    }

    for (const reading of new Set<string>([
      spaced,
      foldDigits(spaced),
      foldFullwidthForms(foldDigits(spaced)),
    ])) {
      if (this.matchesWhole(reading)) {
        return spaced;
      }
    }

    return matchedText;
  }
}

/*
 * A pattern as it reads the texts of a list or a map held under a key
 * (#11502): what it finds in a text alone, and what it found in the
 * value's JSON text on that text's characters - and in its numbers, as
 * numbersInside says. A match reads as the pattern's does (readMatch).
 */
class PlacedScrubRegExp implements ScrubRegExp {
  public readonly source: string;
  public readonly flags: string;
  public readonly numbersInside: ScrubRegExp | undefined;
  private readonly base: ScrubRegExp;
  private readonly placed: ReadonlyMap<string, Array<TextRange>>;

  public constructor(data: {
    base: ScrubRegExp;
    placed: ReadonlyMap<string, Array<TextRange>>;
    numbersInside?: ScrubRegExp | undefined;
  }) {
    this.base = data.base;
    this.placed = data.placed;
    this.numbersInside = data.numbersInside;
    this.source = data.base.source;
    this.flags = data.base.flags;
  }

  public matchRanges(text: string): Array<[number, number]> {
    const own: Array<[number, number]> = this.base.matchRanges(text);
    const inStoredText: Array<TextRange> | undefined = this.placed.get(text);

    if (!inStoredText) {
      return own;
    }

    if (own.length === 0) {
      return inStoredText;
    }

    if (own.length === inStoredText.length) {
      let same: boolean = true;

      for (let index: number = 0; index < own.length; index++) {
        if (
          own[index]![0] !== inStoredText[index]![0] ||
          own[index]![1] !== inStoredText[index]![1]
        ) {
          same = false;
          break;
        }
      }

      if (same) {
        return own;
      }
    }

    return mergeRanges([...own, ...inStoredText]);
  }

  public test(text: string): boolean {
    return this.matchRanges(text).length > 0;
  }

  public replace(
    text: string,
    replacer: (matchedText: string) => string,
  ): string {
    const pieces: Array<string> = [];
    let copiedUpTo: number = 0;

    for (const [start, end] of this.matchRanges(text)) {
      pieces.push(
        text.slice(copiedUpTo, start),
        replacer(text.slice(start, end)),
      );
      copiedUpTo = end;
    }

    pieces.push(text.slice(copiedUpTo));

    return pieces.join("");
  }

  public readMatch(matchedText: string): string {
    return readScrubMatch(this.base, matchedText);
  }
}

/*
 * A pattern that also reads a number sent as a number (#11565): where
 * `findNumberRanges` finds something in the number's text - which the
 * table stores, and Data Security reads - the number is read so, under any
 * key, and an engine writes it as the rule's text. Every other value, and a
 * number it finds nothing in, is read as the pattern reads it: a key that
 * changes what the pattern finds still does, and a list or a map is still
 * read as its JSON text. The one finder of what Scrub It's pattern for a
 * type hides in a number: the type's own detectors, which validate what
 * they find (Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule).
 */
class NumbersReadScrubRegExp implements ScrubRegExp {
  public readonly source: string;
  public readonly flags: string;
  public readonly numbersInside: ScrubRegExp | undefined;
  private readonly base: ScrubRegExp;
  private readonly findNumberRanges: (
    numberText: string,
  ) => Array<[number, number]>;

  public constructor(data: {
    base: ScrubRegExp;
    findNumberRanges: (numberText: string) => Array<[number, number]>;
  }) {
    this.base = data.base;
    this.findNumberRanges = data.findNumberRanges;
    this.source = data.base.source;
    this.flags = data.base.flags;
    this.numbersInside = data.base.numbersInside;
  }

  public test(text: string): boolean {
    return this.base.test(text);
  }

  public replace(
    text: string,
    replacer: (matchedText: string) => string,
  ): string {
    return this.base.replace(text, replacer);
  }

  public matchRanges(text: string): Array<[number, number]> {
    return this.base.matchRanges(text);
  }

  public readMatch(matchedText: string): string {
    return readScrubMatch(this.base, matchedText);
  }

  // See ScrubRegExp.underKey: this, when the key and the value change nothing.
  public underKey(key: string, value: unknown): ScrubRegExp {
    const read: ScrubRegExp = scrubRegExpUnderKey(this.base, key, value);

    if (read !== this.base) {
      return read;
    }

    if (
      typeof value === "number" &&
      Number.isFinite(value) &&
      this.findNumberRanges(String(value)).length > 0
    ) {
      return scrubRegExpFromRanges({
        source: this.source,
        flags: this.flags,
        findRanges: this.findNumberRanges,
      });
    }

    return this;
  }
}

/*
 * A pattern that also hides what `findNumberRanges` finds in a number sent
 * as a number, under any key (NumbersReadScrubRegExp, #11565).
 */
export function scrubRegExpReadingNumbers(
  base: ScrubRegExp,
  findNumberRanges: (numberText: string) => Array<[number, number]>,
): ScrubRegExp {
  return new NumbersReadScrubRegExp({ base, findNumberRanges });
}

/**
 * A custom pattern compiled the way ingest compiles it - ingest calls this -
 * or null when it cannot be: empty, not a regular expression, or one the
 * linear-time matcher cannot run (a back-reference). A rule whose pattern
 * compiles to null scrubs nothing. It reads a value as written and in
 * every reading Data Security's detectors read it in (ReadingsScrubRegExp).
 *
 * Compiled now, so a pattern that cannot run is known now - unless the work
 * allowance of the batch under way is spent (Utils/LinearRegExp/PatternWork.ts):
 * then the rule is kept, and its pattern compiled when it is used.
 */
export function compileScrubRuleCustomRegex(
  customRegex: unknown,
): ScrubRegExp | null {
  if (typeof customRegex !== "string" || customRegex.length === 0) {
    return null;
  }

  let handle: LinearRegExpHandle;

  try {
    handle = new LinearRegExpHandle(customRegex, SCRUB_RULE_REGEX_FLAGS);
  } catch {
    // Longer than any pattern that can run.
    return null;
  }

  try {
    handle.get();
  } catch (error: unknown) {
    if (!(error instanceof PatternWorkLimitError)) {
      return null;
    }
  }

  return new ReadingsScrubRegExp(new CustomScrubRegExp(handle));
}

/**
 * What stops a custom pattern from being saved, or null when it is one
 * ingest can scrub with. Stricter than compileScrubRuleCustomRegex, which
 * says what ingest does with a stored pattern: only spaces count as no
 * pattern, and one that matches empty text is a mistake to refuse.
 */
export function checkScrubRuleCustomRegex(
  customRegex: unknown,
): ScrubRuleCustomRegexCheck | null {
  if (typeof customRegex !== "string" || customRegex.trim().length === 0) {
    return { problem: ScrubRuleCustomRegexProblem.Missing };
  }

  let regex: LinearRegExp;

  try {
    regex = getLinearRegExp(customRegex, SCRUB_RULE_REGEX_FLAGS);
  } catch (error: unknown) {
    if (error instanceof PatternProblemError) {
      return {
        problem: ScrubRuleCustomRegexProblem.CannotRun,
        cannotRunReason: error.reason,
      };
    }

    return {
      problem: ScrubRuleCustomRegexProblem.Invalid,
      reason: getRegexSyntaxErrorReason(error),
    };
  }

  if (matchesEmptyText(regex)) {
    return { problem: ScrubRuleCustomRegexProblem.MatchesEmptyText };
  }

  return null;
}

/*
 * Text that holds the characters scrubbed values sit among - letters,
 * digits, spaces, separators, an address, a key and its value - so a
 * pattern that matches nothing but a position somewhere in a record ("\b",
 * "(?=@)", "(?<=:)\s*", "x*(?=y)") is caught as surely as one that matches
 * empty text on its own ("\d*").
 */
const EMPTY_MATCH_PROBES: ReadonlyArray<string> = [
  "",
  "a",
  "token=abc123; user@example.com",
  "key: value, x y z",
  "Aa1 -_.,:;=/\\@#$%&*+?!()[]{}<>'\"`|^~\t\n",
];

// Whether a compiled pattern ever matches no text at all.
function matchesEmptyText(regex: LinearRegExp): boolean {
  for (const probe of EMPTY_MATCH_PROBES) {
    // matchAll steps past an empty match, so this always ends.
    for (const match of regex.matchAll(probe)) {
      if (match.value === "") {
        return true;
      }
    }
  }

  return false;
}

// A stored log or trace scrub rule, and what ingest knows of its kind.
export interface StoredScrubRule {
  patternType: unknown;
  customRegex: unknown;
  fieldsToScrub: unknown;
  // A Named Attributes rule's keys (#10366): one that names none hides nothing.
  attributeKeys?: unknown;
  knownPatternTypes: ReadonlyArray<string>;
  knownFieldsToScrub: ReadonlyArray<string>;
}

/**
 * Whether a stored rule scrubs nothing at all: ingest skips a rule of a
 * pattern type it does not know and a custom rule whose pattern is empty,
 * and a rule whose fields-to-scrub it does not know matches but scrubs none
 * of the record's fields (a sensitive-keys rule aside: it always scrubs
 * attributes). The rules tables flag such rules, saved before the server
 * refused them, so nobody takes them for protection.
 */
export function doesScrubRuleScrubNothing(data: StoredScrubRule): boolean {
  if (
    typeof data.patternType !== "string" ||
    !data.knownPatternTypes.includes(data.patternType)
  ) {
    return true;
  }

  if (
    data.patternType === SCRUB_RULE_NAMED_KEYS_PATTERN_TYPE &&
    readScrubRuleKeys(data.attributeKeys).length === 0
  ) {
    return true;
  }

  /*
   * Left empty, ingest scrubs every field; a value it does not know, none of
   * them.
   */
  if (
    data.patternType !== SCRUB_RULE_SENSITIVE_KEYS_PATTERN_TYPE &&
    data.patternType !== SCRUB_RULE_NAMED_KEYS_PATTERN_TYPE &&
    typeof data.fieldsToScrub === "string" &&
    data.fieldsToScrub.length > 0 &&
    !data.knownFieldsToScrub.includes(data.fieldsToScrub)
  ) {
    return true;
  }

  return (
    data.patternType === SCRUB_RULE_CUSTOM_PATTERN_TYPE &&
    (typeof data.customRegex !== "string" || data.customRegex.length === 0)
  );
}

/**
 * Whether a stored rule hides every value it reads whole: a custom rule
 * whose pattern ingest cannot run - it does not compile, or it refers back
 * to what an earlier group matched - hides everything rather than store what
 * it was made for (#17133). The rules tables say so, so a person sees why
 * whole values are hidden.
 */
export function doesScrubRuleHideWholeValues(data: StoredScrubRule): boolean {
  return (
    data.patternType === SCRUB_RULE_CUSTOM_PATTERN_TYPE &&
    !doesScrubRuleScrubNothing(data) &&
    compileScrubRuleCustomRegex(data.customRegex) === null
  );
}

/*
 * WHAT A SCRUB RULE LEFT IN PLACE OF A VALUE (#10435).
 *
 * A rule never takes a value away: it leaves something in its place
 * (Server/Utils/Telemetry/ScrubAction.ts), and whatever reads telemetry
 * after the rules have run reads that:
 *
 *   - Redact leaves "[REDACTED]", the same text for every value it hid;
 *   - Mask leaves a hint, the hidden characters as stars: an email's
 *     "j***@***.com", a card's "****-****-****-1234", a custom pattern's
 *     "a*****z" - the same for every value with the same ends;
 *   - Hash leaves the project's token for the value, "[HASHED:" and 16 hex
 *     characters (8 in records stored before #10394): one token per value,
 *     the same every time (ScrubHashTokenFormat).
 *
 * Taken for a value, "[REDACTED]" is one user every redacted user shares:
 * an exception "affected 1 user", a project's AI spend landed on one
 * "[REDACTED]" person, and a playbook offered "[REDACTED]" as the user to
 * suspend. So whatever reads a user id, an email or a team from telemetry
 * asks one of these first:
 *
 *   - isScrubPlaceholder: the value is what a rule left, not the value -
 *     never a name, a person to charge or an account to act on;
 *   - isSharedScrubPlaceholder: Redact or Mask left it, so it stands for
 *     many values at once - not even one to count. A Hash token is not
 *     shared: it stands for one value, so two tokens are two users, and
 *     counting distinct users still works with it.
 *
 * A value holds what a rule left whether the rule hid all of it or part:
 * "auth0|[REDACTED]" is every user whose email a rule redacted out of their
 * id. Redact and Mask outrank Hash: a value that holds "[REDACTED]" beside
 * a token is no one value.
 *
 * Pure, and read in the browser too: a few indexOf calls over the value,
 * however long it is.
 */
export enum ScrubPlaceholderKind {
  Redacted = "redacted",
  Masked = "masked",
  Hashed = "hashed",
}

/*
 * What Redact leaves: the engines' own SCRUB_REDACTED_TEXT
 * (Server/Utils/Telemetry/ScrubAction.ts), written here for the code that
 * runs in the browser too. ScrubPlaceholder.test.ts fails when they differ.
 */
export const SCRUB_REDACTED_PLACEHOLDER: string = "[REDACTED]";

/*
 * What every mask holds: three stars or more in a row. A mask always hides
 * at least three characters (Utils/Telemetry/ScrubMask, ScrubAction.mask,
 * ScrubIpAddress.mask), and no id, email or team name is written so.
 */
export const SCRUB_MASK_MARK: string = "***";

// The hex characters of a token made before tokens were keyed (#10394).
const LEGACY_SCRUB_HASH_TOKEN_HEX_LENGTH: number = 8;

function isLowerHexCode(code: number): boolean {
  return (code >= 48 && code <= 57) || (code >= 97 && code <= 102);
}

// Whether a token of `hexLength` hex characters starts at `start`.
function isScrubHashTokenAt(
  text: string,
  start: number,
  hexLength: number,
): boolean {
  const hexStart: number = start + SCRUB_HASH_TOKEN_PREFIX.length;
  const hexEnd: number = hexStart + hexLength;

  if (
    text.slice(hexEnd, hexEnd + SCRUB_HASH_TOKEN_SUFFIX.length) !==
    SCRUB_HASH_TOKEN_SUFFIX
  ) {
    return false;
  }

  for (let index: number = hexStart; index < hexEnd; index++) {
    if (!isLowerHexCode(text.charCodeAt(index))) {
      return false;
    }
  }

  return true;
}

// Whether a text holds a Hash rule's token anywhere in it, in either form.
function holdsScrubHashToken(text: string): boolean {
  let from: number = 0;

  for (;;) {
    const start: number = text.indexOf(SCRUB_HASH_TOKEN_PREFIX, from);

    if (start === -1) {
      return false;
    }

    if (
      isScrubHashTokenAt(text, start, SCRUB_HASH_TOKEN_HEX_LENGTH) ||
      isScrubHashTokenAt(text, start, LEGACY_SCRUB_HASH_TOKEN_HEX_LENGTH)
    ) {
      return true;
    }

    from = start + 1;
  }
}

/*
 * What a scrub rule left in a value, or null for a value no rule touched
 * (and for anything that is no text).
 */
export function getScrubPlaceholderKind(
  value: unknown,
): ScrubPlaceholderKind | null {
  if (typeof value !== "string" || !value) {
    return null;
  }

  if (value.indexOf(SCRUB_REDACTED_PLACEHOLDER) !== -1) {
    return ScrubPlaceholderKind.Redacted;
  }

  if (value.indexOf(SCRUB_MASK_MARK) !== -1) {
    return ScrubPlaceholderKind.Masked;
  }

  if (holdsScrubHashToken(value)) {
    return ScrubPlaceholderKind.Hashed;
  }

  return null;
}

/*
 * Whether a value is what a scrub rule left rather than the value itself:
 * never a name, a person to charge or an account to act on.
 */
export function isScrubPlaceholder(value: unknown): boolean {
  return getScrubPlaceholderKind(value) !== null;
}

/*
 * Whether Redact or Mask left it: one placeholder for many values, which is
 * no value to count either. A Hash token is not shared.
 */
export function isSharedScrubPlaceholder(value: unknown): boolean {
  const kind: ScrubPlaceholderKind | null = getScrubPlaceholderKind(value);

  return (
    kind === ScrubPlaceholderKind.Redacted ||
    kind === ScrubPlaceholderKind.Masked
  );
}
