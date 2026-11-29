import { getBuiltInDataType } from "../../Types/DataSecurity/DataTypeCatalog";
import { classifyField } from "../DataSecurity/FieldClassifier";
import {
  getHintedDataTypeIds,
  MAX_FIELD_PATH_LENGTH,
} from "../DataSecurity/FieldNameHints";
import { TextRange } from "../DataSecurity/TextReadings";
import { findSensitiveValues, TextMatch } from "../DataSecurity/TextScanner";
import {
  placeRangesOnNumbers,
  readStoredText,
  StoredText,
} from "./ScrubStoredText";

/*
 * THE NUMBERS A SENSITIVE ATTRIBUTE KEYS RULE HIDES (#11565).
 *
 * A Sensitive Attribute Keys rule hides the whole value under a key that
 * looks secret - and Data Security's coverage counts it for every finding
 * under such a key, whatever it holds (TelemetryScrubCoverage). The rule
 * hid every text there, and kept every number: a card number sent as a
 * JSON number under `card_number`, an SSN under `ssn`, which the table
 * stores as their digits and Data Security finds there, stayed while their
 * findings said the rule hid them.
 *
 * A number under such a key is hidden now where Data Security finds
 * sensitive data in it as it reads the attribute - its digits under the
 * key's name, as a field's value is classified (FieldClassifier) - and kept
 * where it finds none. So the counts a key's name holds a word of - an AI
 * call's `gen_ai.usage.input_tokens`, a cookie count - and every number
 * nothing finds stay the numbers they are, as they must for the charts and
 * the sums they feed. Inside a list or a map under such a key, a number on
 * whose characters Data Security finds data in the value's JSON text is
 * hidden, and every number when the key names a type found by the name
 * alone, which the whole value then is.
 *
 * Bounded: a number's text is a few characters, and a list's or a map's is
 * read once, as the scan reads it.
 */

// The longest JSON text of a list or a map read for the numbers in it: what a scan reads of a value.
const MAX_STORED_TEXT_LENGTH: number = 64 * 1024;

// Whether a key names a type found by a field's name alone: then its whole value is that type.
function namesATypeFoundByName(key: string): boolean {
  for (const dataTypeId of getHintedDataTypeIds(
    key.slice(0, MAX_FIELD_PATH_LENGTH),
  )) {
    if (getBuiltInDataType(dataTypeId)?.foundBy === "name") {
      return true;
    }
  }

  return false;
}

/*
 * Whether Data Security finds sensitive data in a number held under a key,
 * as it classifies the attribute: its digits, read under the key's name.
 */
export function isSensitiveDataInNumber(key: string, value: number): boolean {
  if (!Number.isFinite(value)) {
    return false;
  }

  return classifyField(key.slice(0, MAX_FIELD_PATH_LENGTH), [value]).length > 0;
}

/*
 * Of a value under a key that looks secret, which of its numbers a
 * Sensitive Attribute Keys rule hides: a test of a number's text, as JSON
 * writes it - or null where it hides none, and every number stays.
 */
export function findSensitiveKeyNumbers(
  key: string,
  value: unknown,
): ((numberText: string) => boolean) | null {
  if (typeof value === "number") {
    if (!isSensitiveDataInNumber(key, value)) {
      return null;
    }

    const text: string = String(value);

    return (numberText: string): boolean => {
      return numberText === text;
    };
  }

  const stored: StoredText | null = readStoredText(value);

  if (!stored || stored.numbers.length === 0) {
    return null;
  }

  // A type the key names by its name alone: the whole value is of it, its numbers too.
  if (namesATypeFoundByName(key)) {
    return (): boolean => {
      return true;
    };
  }

  const text: string = stored.text.slice(0, MAX_STORED_TEXT_LENGTH);
  const found: Array<TextRange> = findSensitiveValues(text, {
    hintedDataTypeIds: getHintedDataTypeIds(
      key.slice(0, MAX_FIELD_PATH_LENGTH),
    ),
  }).map((match: TextMatch): TextRange => {
    return [match.start, match.end];
  });

  if (found.length === 0) {
    return null;
  }

  const onNumbers: Map<string, Array<TextRange>> = placeRangesOnNumbers(
    stored,
    found,
  );

  return onNumbers.size === 0
    ? null
    : (numberText: string): boolean => {
        return onNumbers.has(numberText);
      };
}
