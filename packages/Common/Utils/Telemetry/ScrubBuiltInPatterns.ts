import LogScrubPatternType from "../../Types/Log/LogScrubPatternType";
import {
  FindRangesUnderKey,
  FoundUnderKey,
  SCRUB_RULE_BUILT_IN_PATTERNS,
  ScrubRegExp,
  scrubRegExpFromBuiltIn,
  scrubRegExpFromRanges,
} from "../../Types/Telemetry/ScrubRule";
import { DataTypeDetector } from "../DataSecurity/Detector";
import {
  COORDINATE_DETECTORS,
  EMAIL_ADDRESS_DETECTORS,
  PHONE_NUMBER_DETECTORS,
  POSTAL_CODE_DETECTORS,
} from "../DataSecurity/Detectors/ContactDetectors";
import { CARD_NUMBER_DETECTORS } from "../DataSecurity/Detectors/FinancialDetectors";
import { US_SSN_DETECTORS } from "../DataSecurity/Detectors/GovernmentIdDetectors";
import {
  getHintedDataTypeIds,
  MAX_FIELD_PATH_LENGTH,
} from "../DataSecurity/FieldNameHints";
import {
  findDetectorRanges,
  findInEveryReading,
  mergeRanges,
  ReadingNeeds,
  TextRange,
  TextReadings,
} from "../DataSecurity/TextReadings";
import { readOwnValue } from "../LookupTable";
import ScrubIpAddress from "./ScrubIpAddress";
import {
  placeRangesOnNumbers,
  placeRangesOnStrings,
  readStoredText,
  StoredText,
} from "./ScrubStoredText";

/*
 * WHAT A BUILT-IN SCRUB PATTERN FINDS IN A VALUE, FOR EVERY PLACE A RULE
 * RUNS.
 *
 * The log and trace engines (and session replays, exceptions and AI calls
 * through them: Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule), the
 * lookup of what reads a value a rule would hide
 * (Utils/Telemetry/ScrubRuleFieldReads) and a metric pipeline rule's
 * Matches Pattern filter compile a built-in pattern here, so a rule means
 * the same thing wherever it runs.
 *
 * A rule covers every finding of its data type (Data Security's coverage,
 * DATA_TYPE_OF_SCRUB_PATTERN_TYPE), so where the detectors find more than a
 * pattern does, the pattern hides what they find too, through the one
 * function every rule built on the detectors finds with
 * (DataSecurity/TextReadings.findDetectorRanges):
 *
 *  - IP Address: what Data Security calls an IP address and nothing else
 *    (ScrubIpAddress, #10393): an address right after a key's colon too
 *    (#10936), and in a percent-encoded URL (#10467);
 *  - Email Address: its own pattern's matches, in the text as written and
 *    with its percent-escapes read - jane.doe%40acmecorp.io in a URL's
 *    query string (#10935) - and with its fullwidth letters read, an
 *    address typed in fullwidth, ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ (#11385), and
 *    every address the email detectors find: one in any script,
 *    张伟@acmecorp.io or почта@пример.рф (#10960);
 *  - Credit Card Number: its own pattern's matches, in the text as written,
 *    with every script's digits read by their values - a card in
 *    fullwidth, Arabic-Indic or Persian digits (#10960) - in a URL, its
 *    groups apart by %20 or by a "+" as a query string writes a space
 *    (card=4539+1488+0343+6467, #11199), and typed wholly in fullwidth,
 *    its groups apart by fullwidth hyphens or ideographic spaces
 *    (４１１１－１１１１－１１１１－１１１１, #11115) or by another dash
 *    (4111–1111–1111–1111, #11385), and every card the card detectors
 *    find, an American Express number's 15 digits among them;
 *  - Phone Number: its own pattern's matches - North American numbers -
 *    and every phone number the detectors find (#11025, #11030): an
 *    international one, +44 20 7946 0958 or +49 30 123456, in the groups
 *    people write it in, a North American one as people write it, and a
 *    UK mobile, each on its own; and a national number of 9 to 12 digits
 *    of no other shape beside a word that names it, "tel 02012345678"
 *    (#11114); each in the text as written, with its percent-escapes read
 *    (/callback?phone=%2B44%2020%207946%200958), as a query string writes
 *    it (phone=%2B44+20+7946+0958, #11199), with every script's digits
 *    read, and typed wholly in fullwidth, its plus sign, hyphens,
 *    parentheses and ideographic spaces too (＋８１ ３－１２３４－５６７８,
 *    #11115), its groups apart by another dash and the words beside it
 *    typed in fullwidth (ＴＥＬ ＋８１ ３ー１２３４ー５６７８, #11385). What
 *    only looks like one is left: an order number, a timestamp or a time
 *    zone's offset, a version, a decimal or a coordinate (ContactDetectors,
 *    isWrittenAsPhoneNumber), and a national number no word names, "order
 *    02012345678";
 *  - SSN: its own pattern's matches, 123-45-6789, and every Social
 *    Security number the detectors find - in its groups set apart by dots
 *    or spaces too, by the SSA's rules, on its own, and as nine digits in a
 *    row beside a word that says SSN, "SSN 536221234" (#11114) - each in
 *    the text as written, with every script's digits read (#11030), in a
 *    URL, ssn=123+45+6789 (#11199), and typed wholly in fullwidth,
 *    ５３６－２２－８７３１ (#11115), or with another dash between its groups,
 *    536–22–8731 (#11385). Nine digits no word names, "ref 536221234",
 *    are left.
 *
 * Each pattern's own matches are kept, so a rule hides everything it hid
 * before. What two readings or the pattern and a detector share is one
 * match, hidden whole, and placed on the characters the text writes it
 * with, escapes and "+"s and fullwidth forms and all. A value the
 * detectors call a phone number or a Social Security number only beside a
 * word that names it is hidden where one of those words is near it in the
 * value the rule reads, as the scanner judges it
 * (TextReadings.findDetectorRanges): a log body's "phone=0201234567", an
 * attribute's "ssn: 536221234" - or, in a value an engine hands with the
 * key it is held under, where the key's name names it, as the scanner
 * counts a field's name: 02012345678 under `user.phone`, 536221234 under
 * `customer.ssn`, and inside a list or a map as Data Security reads its
 * JSON text (readsUnderKey, #11383).
 *
 * In time in line with the text's length: each pattern and detector is
 * bounded, each reading of a text is made once, and a detector that needs
 * its words looks for them only around its candidates.
 */

const EMAIL_PATTERN: RegExp =
  SCRUB_RULE_BUILT_IN_PATTERNS[LogScrubPatternType.Email]!;
const CREDIT_CARD_PATTERN: RegExp =
  SCRUB_RULE_BUILT_IN_PATTERNS[LogScrubPatternType.CreditCard]!;
const PHONE_NUMBER_PATTERN: RegExp =
  SCRUB_RULE_BUILT_IN_PATTERNS[LogScrubPatternType.PhoneNumber]!;
const SSN_PATTERN: RegExp =
  SCRUB_RULE_BUILT_IN_PATTERNS[LogScrubPatternType.SSN]!;

const EMAIL_SCRUB_REGEX: ScrubRegExp = scrubRegExpFromBuiltIn(EMAIL_PATTERN);
const CREDIT_CARD_SCRUB_REGEX: ScrubRegExp =
  scrubRegExpFromBuiltIn(CREDIT_CARD_PATTERN);
const PHONE_NUMBER_SCRUB_REGEX: ScrubRegExp =
  scrubRegExpFromBuiltIn(PHONE_NUMBER_PATTERN);
const SSN_SCRUB_REGEX: ScrubRegExp = scrubRegExpFromBuiltIn(SSN_PATTERN);

/*
 * Whether a text holds at least `minDigits` ASCII digits, or a character that
 * can read as digits ("%" escape or a non-ASCII script's digit, U+0660+): a
 * cheap single-pass check that skips texts with too few digits to hold a card,
 * phone or Social Security number.
 */
function hasEnoughDigitsOrSpecial(text: string, minDigits: number): boolean {
  let digits: number = 0;

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code >= 0x30 && code <= 0x39) {
      digits++;

      if (digits >= minDigits) {
        return true;
      }
    } else if (code === 0x25 || code >= 0x0660) {
      return true;
    }
  }

  return false;
}

/*
 * Every reading an email address is read in: as written, with its
 * percent-escapes read, and with its fullwidth letters read (#11385), as
 * the email detectors read one.
 */
const EVERY_READING_OF_AN_ADDRESS: ReadingNeeds = {
  readsPercentEncoded: true,
  readsFullwidthLetters: true,
};

/*
 * Where an Email Address rule's matches are: its pattern's, as written,
 * with the text's percent-escapes read and with its fullwidth letters read
 * (ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ, #11385), and every address the email
 * detectors find, ranges two of them share made one.
 */
export function findEmailAddressRanges(text: string): Array<TextRange> {
  if (!text) {
    return [];
  }

  // Single-pass scan for "@", "%", "+", fullwidth "@", non-ASCII and "--" (punycode xn--).
  let hasAt: boolean = false;
  let hasPercentOrPlus: boolean = false;
  let hasNonAscii: boolean = false;
  let hasFullwidthAt: boolean = false;
  let hasDoubleDash: boolean = false;
  let prevCode: number = 0;

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code === 0x40) {
      hasAt = true;
    } else if (code === 0x25 || code === 0x2b) {
      hasPercentOrPlus = true;
    } else if (code >= 0x80) {
      hasNonAscii = true;

      if (code === 0xff20) {
        hasFullwidthAt = true;
      }
    } else if (code === 0x2d && prevCode === 0x2d) {
      hasDoubleDash = true;
    }

    prevCode = code;
  }

  // No "@", no escape one could be written as (%40) and no fullwidth one: no address.
  if (!hasAt && !hasPercentOrPlus && !hasFullwidthAt) {
    return [];
  }

  /*
   * On pure ASCII with no "%", no "+" and no "--" (so no punycode TLD such as
   * .xn--p1ai), the text has only one reading (as written) and both email
   * detectors are strict subsets of EMAIL_PATTERN.
   */
  if (!hasNonAscii && !hasPercentOrPlus && !hasDoubleDash) {
    return EMAIL_SCRUB_REGEX.matchRanges(text);
  }

  const readings: TextReadings = new TextReadings(text);

  return mergeRanges([
    ...findInEveryReading({
      text,
      needs: EVERY_READING_OF_AN_ADDRESS,
      findIn: (reading: string): Array<TextRange> => {
        return EMAIL_SCRUB_REGEX.matchRanges(reading);
      },
      readings,
    }),
    ...findDetectorRanges(EMAIL_ADDRESS_DETECTORS, text, readings),
  ]);
}

/*
 * Every reading a number is read in: as written, with its percent-escapes
 * read, as a URL's query string reads it (a "+" for a space, #11199), with
 * every script's digits read by their values, with its fullwidth signs and
 * separators read as ASCII (#11115) and the other dashes between its
 * digits as hyphens, and with the fullwidth ASCII block read as ASCII
 * (#11385) - as the card, phone and Social Security number detectors read
 * one (withEveryReading).
 */
const EVERY_READING_OF_A_NUMBER: ReadingNeeds = {
  readsPercentEncoded: true,
  readsDigitsOfEveryScript: true,
  readsPlusAsSpace: true,
  readsFullwidthForms: true,
  readsFullwidthLetters: true,
};

/*
 * Where a Credit Card rule's matches are: its pattern's, in every reading
 * of a number - as written, in a URL with %20 or "+" between its groups,
 * in every script's digits - and every card the card detectors find,
 * ranges two of them share made one. `hintedDataTypeIds`: as
 * findPhoneNumberRanges' - under `payment.card_number` a whole value of a
 * card's shape that passes its check is one, written in groups no brand
 * prints, 4111 11 1111 1111 1111 (#11502).
 */
export function findCardNumberRanges(
  text: string,
  hintedDataTypeIds?: ReadonlySet<string> | undefined,
): Array<TextRange> {
  if (!text || !hasEnoughDigitsOrSpecial(text, 12)) {
    return [];
  }

  const readings: TextReadings = new TextReadings(text);

  return mergeRanges([
    ...findInEveryReading({
      text,
      needs: EVERY_READING_OF_A_NUMBER,
      findIn: (reading: string): Array<TextRange> => {
        return CREDIT_CARD_SCRUB_REGEX.matchRanges(reading);
      },
      readings,
    }),
    ...findDetectorRanges(CARD_NUMBER_DETECTORS, text, readings, {
      hintedDataTypeIds,
    }),
  ]);
}

/*
 * Where a Phone Number rule's matches are: its pattern's, in every reading
 * of a number - as written, with the text's percent-escapes read, as a
 * query string writes it, with every script's digits read by their values
 * and its fullwidth forms read - and every phone number the detectors
 * find, a national one beside a word that names it, ranges two of them
 * share made one. `hintedDataTypeIds`: the types the name of the field the
 * text is the value of hints at, for a text under a key (#11383): under
 * `user.phone` a national number needs no word, and a whole value of a
 * phone's shape is one (TextReadings.findDetectorRanges).
 */
export function findPhoneNumberRanges(
  text: string,
  hintedDataTypeIds?: ReadonlySet<string> | undefined,
): Array<TextRange> {
  const minDigits: number = hintedDataTypeIds?.has("phone-number") ? 2 : 8;

  if (!text || !hasEnoughDigitsOrSpecial(text, minDigits)) {
    return [];
  }

  const readings: TextReadings = new TextReadings(text);

  return mergeRanges([
    ...findInEveryReading({
      text,
      needs: EVERY_READING_OF_A_NUMBER,
      findIn: (reading: string): Array<TextRange> => {
        return PHONE_NUMBER_SCRUB_REGEX.matchRanges(reading);
      },
      readings,
    }),
    ...findDetectorRanges(PHONE_NUMBER_DETECTORS, text, readings, {
      hintedDataTypeIds,
    }),
  ]);
}

/*
 * Where an SSN rule's matches are: its pattern's, in every reading of a
 * number - as written, in a URL, in every script's digits, in fullwidth -
 * and every Social Security number the detectors find, nine digits in a
 * row beside a word that says SSN, ranges two of them share made one.
 * `hintedDataTypeIds`: as findPhoneNumberRanges' - under `customer.ssn`
 * nine digits in a row need no word (#11383).
 */
export function findSsnRanges(
  text: string,
  hintedDataTypeIds?: ReadonlySet<string> | undefined,
): Array<TextRange> {
  if (!text || !hasEnoughDigitsOrSpecial(text, 9)) {
    return [];
  }

  const readings: TextReadings = new TextReadings(text);

  return mergeRanges([
    ...findInEveryReading({
      text,
      needs: EVERY_READING_OF_A_NUMBER,
      findIn: (reading: string): Array<TextRange> => {
        return SSN_SCRUB_REGEX.matchRanges(reading);
      },
      readings,
    }),
    ...findDetectorRanges(US_SSN_DETECTORS, text, readings, {
      hintedDataTypeIds,
    }),
  ]);
}

/*
 * Where a Postal Code rule's matches are (#11502): every postal code the
 * detectors find - a UK postcode and a Canadian postal code on their own,
 * in every reading they read, and a US ZIP code or ZIP+4 beside a word
 * that names it ("zip 94107"), as the scanner judges the word near it.
 * `hintedDataTypeIds`: as findPhoneNumberRanges' - under `address.zip` a
 * ZIP code needs no word, and a whole value of its shape is one.
 */
export function findPostalCodeRanges(
  text: string,
  hintedDataTypeIds?: ReadonlySet<string> | undefined,
): Array<TextRange> {
  if (!text) {
    return [];
  }

  return findDetectorRanges(POSTAL_CODE_DETECTORS, text, undefined, {
    hintedDataTypeIds,
  });
}

/*
 * Where a Coordinates rule's matches are (#11502): every precise location
 * the detectors find - a latitude and longitude pair on its own, and one
 * coordinate beside a word that names it ("lat 51.50722").
 * `hintedDataTypeIds`: as findPhoneNumberRanges' - under `location.lat` a
 * lone coordinate needs no word, and a whole value of its shape is one.
 */
export function findCoordinateRanges(
  text: string,
  hintedDataTypeIds?: ReadonlySet<string> | undefined,
): Array<TextRange> {
  if (!text) {
    return [];
  }

  return findDetectorRanges(COORDINATE_DETECTORS, text, undefined, {
    hintedDataTypeIds,
  });
}

// What a pattern reads, as a RegExp's source would say it: its detectors' patterns side by side.
function sourceOfDetectors(detectors: ReadonlyArray<DataTypeDetector>): string {
  return detectors
    .map((detector: DataTypeDetector): string => {
      return `(?:${detector.pattern.source})`;
    })
    .join("|");
}

// The most keys whose hints are remembered: a project's attributes are a few hundred.
const MAX_REMEMBERED_KEYS: number = 4_096;

// What a key's name hints at, by its first characters, which are all a name is read by.
const hintsOfKeys: Map<string, ReadonlySet<string>> = new Map<
  string,
  ReadonlySet<string>
>();

/*
 * The data types a key's name hints at, as Data Security reads a field's
 * name (FieldNameHints.getHintedDataTypeIds): the same few keys are read
 * on every record, so each is read once.
 */
export function getHintsOfKey(key: string): ReadonlySet<string> {
  const read: string = key.slice(0, MAX_FIELD_PATH_LENGTH);
  let hints: ReadonlySet<string> | undefined = hintsOfKeys.get(read);

  if (hints === undefined) {
    if (hintsOfKeys.size >= MAX_REMEMBERED_KEYS) {
      hintsOfKeys.clear();
    }

    hints = getHintedDataTypeIds(read);
    hintsOfKeys.set(read, hints);
  }

  return hints;
}

/*
 * A NUMBER UNDER A KEY THAT NAMES NOTHING, AS DATA SECURITY READS IT
 * (#11565).
 *
 * The table stores a number as its text, and Data Security finds a value
 * of some types in a number's digits alone, with no word or key beside
 * them: a card number sent as a JSON number, payment.ref: 4539148803436467,
 * is one by its shape, its brand's range and length and its Luhn check.
 * Its coverage counts the type's rule for that finding, so the rule hides
 * such a number too - where the type's own detectors find a value in its
 * text and validate it, never by the type's looser pattern (sixteen digits
 * of any kind, ten for a phone number), so a timestamp, a count or an id
 * that passes no check stays the number it is. An id that does pass every
 * check is a card number to Data Security as well, and is hidden with it.
 * A number the detectors find nothing in, or only a value that needs a word
 * a number has none of, is kept: null.
 */
function readsNumberAlone(
  detectors: ReadonlyArray<DataTypeDetector>,
  value: number,
): FoundUnderKey | null {
  if (!Number.isFinite(value)) {
    return null;
  }

  const findRanges: (text: string) => Array<TextRange> = (
    text: string,
  ): Array<TextRange> => {
    return findDetectorRanges(detectors, text);
  };

  return findRanges(String(value)).length > 0 ? { findRanges } : null;
}

/*
 * A RULE OF A TYPE DATA SECURITY FINDS BY A KEY OR A WORD READS A VALUE
 * UNDER ITS KEY AS DATA SECURITY READS IT (#11383, #11500, #11502).
 *
 * Data Security finds a national number of 9 to 12 digits, or an SSN as
 * nine digits in a row, beside a word that names it - and in a field whose
 * name names it: `user.phone` holding 02012345678, `customer.ssn` holding
 * 536221234 (TextScanner's hintedDataTypeIds), and a whole value of a
 * phone's shape there, "020 1234 5678" (FieldClassifier). So it finds a US
 * ZIP code beside "zip" or under `address.zip`, a lone coordinate beside
 * "lat" or under `location.lat`, and a card under `payment.card_number`
 * written in groups no brand prints. A rule handed the value alone kept
 * those values, while Data Security's coverage said the rule hid them. So
 * an engine hands a rule the key a value is held under
 * (ScrubRegExp.underKey), and the rule reads the value as Data Security
 * reads it:
 *
 *  - a text under a key whose name hints the type is read with the name
 *    for the word every candidate needs, and whole by the type's shape
 *    (TextReadings.findDetectorRanges) - and so is a number sent under
 *    such a key, 536221234 under `customer.ssn`, which the table stores and
 *    Data Security reads as its text; under any other key a number stays
 *    the number it is, as a timestamp or an id must - unless the type's
 *    detectors find a value in its digits alone, as a card number's, which
 *    Data Security finds there too (readsNumberAlone, #11565);
 *  - a list or a map is read as the JSON text the table stores it as
 *    (ScrubStoredText), with its key's name for that word when it hints the
 *    type, as Data Security reads it there: a map's key is a word right
 *    beside its value, and a word another of its texts writes is near it,
 *    [{"system":"phone","value":"02012345678"}]. What the type's detectors
 *    find there is hidden in the texts that hold it, and each text is read
 *    as itself as well, as before - and in the numbers that hold it
 *    (#11500): [{"system":"phone","value":2012345678}], [536221234] under
 *    `customer.ssn`, and a pair of coordinates sent as two numbers,
 *    [51.50722,-0.12750], have their numbers written as the rule's text, as
 *    a number alone under its key is. A number nothing found there stays
 *    the number it is.
 *
 * A key that hints nothing, over a text, changes nothing: the rule reads
 * the value alone, as it always has.
 */
function readsUnderKey(data: {
  dataTypeId: string;
  detectors: ReadonlyArray<DataTypeDetector>;
  findRanges: (
    text: string,
    hintedDataTypeIds?: ReadonlySet<string> | undefined,
  ) => Array<TextRange>;
}): FindRangesUnderKey {
  return (key: string, value: unknown): FoundUnderKey | null => {
    const hints: ReadonlySet<string> = getHintsOfKey(key);
    const hinted: ReadonlySet<string> | undefined = hints.has(data.dataTypeId)
      ? hints
      : undefined;

    // A text, or a number, which the table stores and Data Security reads as its text.
    if (typeof value === "string" || typeof value === "number") {
      if (hinted) {
        return {
          findRanges: (text: string): Array<TextRange> => {
            return data.findRanges(text, hinted);
          },
        };
      }

      return typeof value === "number"
        ? readsNumberAlone(data.detectors, value)
        : null;
    }

    const stored: StoredText | null = readStoredText(value);

    if (!stored) {
      return null;
    }

    const found: Array<TextRange> = findDetectorRanges(
      data.detectors,
      stored.text,
      undefined,
      { hintedDataTypeIds: hinted },
    );

    if (found.length === 0) {
      return null;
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
      return null;
    }

    for (const [keyText, keyRanges] of placed.entries()) {
      if (keyRanges.length > 1) {
        placed.set(keyText, mergeRanges(keyRanges));
      }
    }

    return {
      findRanges: (text: string): Array<TextRange> => {
        const own: Array<TextRange> = data.findRanges(text);
        const inStoredText: Array<TextRange> | undefined = placed.get(text);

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
      },
      // Only what was found on a number's characters: never the type's own pattern (#11500).
      findNumberRanges:
        onNumbers.size > 0
          ? (numberText: string): Array<TextRange> => {
              return mergeRanges(onNumbers.get(numberText) || []);
            }
          : undefined,
    };
  };
}

const PHONE_NUMBER_UNDER_KEY: FindRangesUnderKey = readsUnderKey({
  dataTypeId: "phone-number",
  detectors: PHONE_NUMBER_DETECTORS,
  findRanges: findPhoneNumberRanges,
});

const SSN_UNDER_KEY: FindRangesUnderKey = readsUnderKey({
  dataTypeId: "us-ssn",
  detectors: US_SSN_DETECTORS,
  findRanges: findSsnRanges,
});

const CARD_NUMBER_UNDER_KEY: FindRangesUnderKey = readsUnderKey({
  dataTypeId: "credit-card-number",
  detectors: CARD_NUMBER_DETECTORS,
  findRanges: findCardNumberRanges,
});

const POSTAL_CODE_UNDER_KEY: FindRangesUnderKey = readsUnderKey({
  dataTypeId: "postal-code",
  detectors: POSTAL_CODE_DETECTORS,
  findRanges: findPostalCodeRanges,
});

const COORDINATES_UNDER_KEY: FindRangesUnderKey = readsUnderKey({
  dataTypeId: "geolocation",
  detectors: COORDINATE_DETECTORS,
  findRanges: findCoordinateRanges,
});

const POSTAL_CODE_SOURCE: string = sourceOfDetectors(POSTAL_CODE_DETECTORS);
const COORDINATES_SOURCE: string = sourceOfDetectors(COORDINATE_DETECTORS);

/*
 * A built-in pattern as a rule runs it - or null for a pattern type no
 * table lists (a custom pattern, a key-targeted rule): those are compiled
 * where their rule is.
 */
export function compileBuiltInScrubPattern(
  patternType: string,
): ScrubRegExp | null {
  switch (patternType) {
    case LogScrubPatternType.IPAddress:
      return ScrubIpAddress.toScrubRegExp();
    case LogScrubPatternType.Email:
      return scrubRegExpFromRanges({
        source: EMAIL_PATTERN.source,
        flags: EMAIL_PATTERN.flags,
        findRanges: findEmailAddressRanges,
      });
    case LogScrubPatternType.CreditCard:
      return scrubRegExpFromRanges({
        source: CREDIT_CARD_PATTERN.source,
        flags: CREDIT_CARD_PATTERN.flags,
        findRanges: (text: string): Array<TextRange> => {
          return findCardNumberRanges(text);
        },
        findRangesUnderKey: CARD_NUMBER_UNDER_KEY,
      });
    case LogScrubPatternType.PhoneNumber:
      return scrubRegExpFromRanges({
        source: PHONE_NUMBER_PATTERN.source,
        flags: PHONE_NUMBER_PATTERN.flags,
        findRanges: (text: string): Array<TextRange> => {
          return findPhoneNumberRanges(text);
        },
        findRangesUnderKey: PHONE_NUMBER_UNDER_KEY,
      });
    case LogScrubPatternType.SSN:
      return scrubRegExpFromRanges({
        source: SSN_PATTERN.source,
        flags: SSN_PATTERN.flags,
        findRanges: (text: string): Array<TextRange> => {
          return findSsnRanges(text);
        },
        findRangesUnderKey: SSN_UNDER_KEY,
      });
    case LogScrubPatternType.PostalCode:
      return scrubRegExpFromRanges({
        source: POSTAL_CODE_SOURCE,
        flags: "g",
        findRanges: (text: string): Array<TextRange> => {
          return findPostalCodeRanges(text);
        },
        findRangesUnderKey: POSTAL_CODE_UNDER_KEY,
      });
    case LogScrubPatternType.Coordinates:
      return scrubRegExpFromRanges({
        source: COORDINATES_SOURCE,
        flags: "g",
        findRanges: (text: string): Array<TextRange> => {
          return findCoordinateRanges(text);
        },
        findRangesUnderKey: COORDINATES_UNDER_KEY,
      });
    default: {
      /*
       * The saved rule's own word: a pattern type no table lists matches
       * nothing (a plain read answered "constructor" with a function).
       */
      const builtIn: RegExp | undefined = readOwnValue(
        SCRUB_RULE_BUILT_IN_PATTERNS,
        patternType,
      );

      // An instance of its own, so lastIndex is independent per use.
      return builtIn ? scrubRegExpFromBuiltIn(builtIn) : null;
    }
  }
}
