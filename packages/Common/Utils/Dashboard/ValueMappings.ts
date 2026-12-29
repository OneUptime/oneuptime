import Color, { RGB } from "../../Types/Color";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
  DashboardValueMappings,
} from "../../Types/Dashboard/DashboardValueMapping";
import { parseColor } from "../ColorContrast";
import { readTableThresholdNumber, roundTableValue } from "./TableThresholds";

/*
 * What a value says in words (Types/Dashboard/DashboardValueMapping).
 * React-free, so the widgets, their settings and the tests read one copy of
 * the rules:
 *
 *   - What is stored is read leniently (readValueMappings), as thresholds
 *     are: a dashboard's config is JSON that the API, Terraform or a hand
 *     edit may have written, so "80" is 80, and a mapping that matches
 *     nothing, or says nothing, is no mapping.
 *   - A number is compared as the widget shows it: a table's cell that says
 *     80% is 80, whatever is behind the point.
 *   - The first in the list that fits a value is in force. "0 to 80", "80 to
 *     95" and "95 to 100" leave no gap between them, and 80 is the first's.
 */

// A stored text: what it says, without the space around it.
const readText: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  if (typeof value === "string") {
    return value.trim() || undefined;
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }

  return undefined;
};

// A stored color as a code ("#ef4444"), or none for anything that is not one.
const readColor: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  const color: RGB | null = parseColor(
    value instanceof Color || typeof value === "string" ? value : null,
  );

  return color ? Color.rgbToColor(color).toString() : undefined;
};

/*
 * One stored mapping, or null for one that is not in force: it names no
 * value to match, or neither words nor a color to show. A range typed the
 * other way round (100 to 80) is the same range.
 */
export const readValueMapping: (
  value: unknown,
) => DashboardValueMapping | null = (
  value: unknown,
): DashboardValueMapping | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const stored: Record<string, unknown> = value as Record<string, unknown>;
  const text: string | undefined = readText(stored["text"]);
  const color: string | undefined = readColor(stored["color"]);

  if (!text && !color) {
    return null;
  }

  const shown: Pick<DashboardValueMapping, "text" | "color"> = {
    ...(text ? { text } : {}),
    ...(color ? { color } : {}),
  };

  if (stored["match"] === DashboardValueMappingMatch.NoData) {
    return { match: DashboardValueMappingMatch.NoData, ...shown };
  }

  if (stored["match"] === DashboardValueMappingMatch.Range) {
    const from: number | undefined = readTableThresholdNumber(stored["from"]);
    const to: number | undefined = readTableThresholdNumber(stored["to"]);

    if (from === undefined && to === undefined) {
      return null;
    }

    const isReversed: boolean =
      from !== undefined && to !== undefined && from > to;

    return {
      match: DashboardValueMappingMatch.Range,
      from: isReversed ? to : from,
      to: isReversed ? from : to,
      ...shown,
    };
  }

  const matched: string | undefined = readText(stored["value"]);

  if (stored["match"] !== DashboardValueMappingMatch.Value || !matched) {
    return null;
  }

  return { match: DashboardValueMappingMatch.Value, value: matched, ...shown };
};

// The mappings in force of what is stored, or null when there is none.
export const readValueMappings: (
  value: unknown,
) => DashboardValueMappings | null = (
  value: unknown,
): DashboardValueMappings | null => {
  if (!value || typeof value !== "object") {
    return null;
  }

  const stored: Record<string, unknown> = value as Record<string, unknown>;
  const mappings: Array<DashboardValueMapping> = (
    Array.isArray(stored["mappings"]) ? stored["mappings"] : []
  )
    .map(readValueMapping)
    .filter(
      (
        mapping: DashboardValueMapping | null,
      ): mapping is DashboardValueMapping => {
        return mapping !== null;
      },
    );

  if (mappings.length === 0) {
    return null;
  }

  return { mappings, isValueShown: stored["isValueShown"] === true };
};

// What a widget has to show: a number, a word, a yes or no, or nothing.
export type MappableValue = number | string | boolean | null | undefined;

const isNoValue: (value: MappableValue) => boolean = (
  value: MappableValue,
): boolean => {
  return (
    value === null ||
    value === undefined ||
    (typeof value === "number" && !Number.isFinite(value)) ||
    (typeof value === "string" && value.trim() === "")
  );
};

// The two ends of a range, one left out being open.
interface RangeEnds {
  from: number;
  to: number;
}

const getRangeEnds: (mapping: DashboardValueMapping) => RangeEnds = (
  mapping: DashboardValueMapping,
): RangeEnds => {
  return {
    from: mapping.from ?? Number.NEGATIVE_INFINITY,
    to: mapping.to ?? Number.POSITIVE_INFINITY,
  };
};

const isInRange: (mapping: DashboardValueMapping, value: number) => boolean = (
  mapping: DashboardValueMapping,
  value: number,
): boolean => {
  const ends: RangeEnds = getRangeEnds(mapping);

  return value >= ends.from && value <= ends.to;
};

/*
 * The mapping in force for a value, or null when none fits it: the first in
 * the list that does.
 *
 * `decimals` is how many the value is shown with, for a widget that rounds
 * it: the number on screen is the one compared. A word is compared without
 * regard to case, and one that is a number ("500", a status code's label)
 * is in the ranges that hold it.
 */
export const findValueMapping: (data: {
  value: MappableValue;
  mappings: DashboardValueMappings | null | undefined;
  decimals?: number | undefined;
}) => DashboardValueMapping | null = (data: {
  value: MappableValue;
  mappings: DashboardValueMappings | null | undefined;
  decimals?: number | undefined;
}): DashboardValueMapping | null => {
  const mappings: Array<DashboardValueMapping> = data.mappings?.mappings || [];

  if (isNoValue(data.value)) {
    return (
      mappings.find((mapping: DashboardValueMapping): boolean => {
        return mapping.match === DashboardValueMappingMatch.NoData;
      }) || null
    );
  }

  const asNumber: number | undefined = readTableThresholdNumber(data.value);
  const shown: number | undefined =
    asNumber !== undefined &&
    typeof data.value === "number" &&
    data.decimals !== undefined
      ? roundTableValue(asNumber, data.decimals)
      : asNumber;
  const word: string = String(data.value).trim().toLowerCase();

  return (
    mappings.find((mapping: DashboardValueMapping): boolean => {
      if (mapping.match === DashboardValueMappingMatch.Range) {
        return shown !== undefined && isInRange(mapping, shown);
      }

      if (mapping.match !== DashboardValueMappingMatch.Value) {
        return false;
      }

      const matched: string = mapping.value || "";

      return (
        matched.toLowerCase() === word ||
        (shown !== undefined && readTableThresholdNumber(matched) === shown)
      );
    }) || null
  );
};

/*
 * What the settings do to a mapping (Canvas/ValueMappingsEditor). Its
 * stored value is written as it is typed, so a mapping half typed stays in
 * the list, and is simply not in force yet (readValueMapping).
 */

// Whether a mapping being written names what it is about.
export const isValueMappingMatchSet: (
  mapping: DashboardValueMapping,
) => boolean = (mapping: DashboardValueMapping): boolean => {
  if (mapping.match === DashboardValueMappingMatch.NoData) {
    return true;
  }

  if (mapping.match === DashboardValueMappingMatch.Range) {
    return (
      readTableThresholdNumber(mapping.from) !== undefined ||
      readTableThresholdNumber(mapping.to) !== undefined
    );
  }

  return readText(mapping.value) !== undefined;
};

// Whether two mappings, both in force, can fit the same value.
const canFitSameValue: (
  one: DashboardValueMapping,
  other: DashboardValueMapping,
) => boolean = (
  one: DashboardValueMapping,
  other: DashboardValueMapping,
): boolean => {
  if (
    one.match === DashboardValueMappingMatch.Range &&
    other.match === DashboardValueMappingMatch.Range
  ) {
    const ends: RangeEnds = getRangeEnds(one);
    const otherEnds: RangeEnds = getRangeEnds(other);

    return ends.from <= otherEnds.to && otherEnds.from <= ends.to;
  }

  if (one.match === DashboardValueMappingMatch.Range) {
    return canFitSameValue(other, one);
  }

  if (one.match === DashboardValueMappingMatch.NoData) {
    return other.match === DashboardValueMappingMatch.NoData;
  }

  // One value: whatever it is, the other fits it or does not.
  return (
    findValueMapping({ value: one.value, mappings: { mappings: [other] } }) !==
    null
  );
};

/*
 * Whether some value fits two of a widget's mappings, so that it is their
 * order that decides, and the settings say so.
 */
export const doValueMappingsOverlap: (
  mappings: ReadonlyArray<DashboardValueMapping>,
) => boolean = (mappings: ReadonlyArray<DashboardValueMapping>): boolean => {
  const inForce: Array<DashboardValueMapping> =
    readValueMappings({ mappings })?.mappings || [];

  return inForce.some(
    (mapping: DashboardValueMapping, index: number): boolean => {
      return inForce
        .slice(index + 1)
        .some((later: DashboardValueMapping): boolean => {
          return canFitSameValue(mapping, later);
        });
    },
  );
};

/*
 * A mapping made about something else: one value, a range or no data. Its
 * words and its color stay, and a number typed for one goes on to the
 * other: the value 95 becomes the range from 95.
 */
export const changeValueMappingMatch: (
  mapping: DashboardValueMapping,
  match: DashboardValueMappingMatch,
) => DashboardValueMapping = (
  mapping: DashboardValueMapping,
  match: DashboardValueMappingMatch,
): DashboardValueMapping => {
  if (mapping.match === match) {
    return mapping;
  }

  const next: DashboardValueMapping = { match };

  if (match === DashboardValueMappingMatch.Range) {
    const from: number | undefined = readTableThresholdNumber(mapping.value);

    if (from !== undefined) {
      next.from = from;
    }
  }

  if (match === DashboardValueMappingMatch.Value) {
    const value: number | undefined = mapping.from ?? mapping.to;

    if (value !== undefined) {
      next.value = String(value);
    }
  }

  if (mapping.text !== undefined) {
    next.text = mapping.text;
  }

  if (mapping.color !== undefined) {
    next.color = mapping.color;
  }

  return next;
};

/*
 * The mapping an Add starts with: after a range, the range from where that
 * one ends - they are most often a scale, typed upwards - and else a value.
 */
export const getNextValueMapping: (
  mappings: ReadonlyArray<DashboardValueMapping>,
) => DashboardValueMapping = (
  mappings: ReadonlyArray<DashboardValueMapping>,
): DashboardValueMapping => {
  const last: DashboardValueMapping | undefined = mappings[mappings.length - 1];

  if (last?.match !== DashboardValueMappingMatch.Range) {
    return { match: DashboardValueMappingMatch.Value };
  }

  return last.to === undefined
    ? { match: DashboardValueMappingMatch.Range }
    : { match: DashboardValueMappingMatch.Range, from: last.to };
};
