import { RGB } from "../../../Types/Color";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
} from "../../../Types/Dashboard/DashboardValueMapping";
import { parseColor } from "../../ColorContrast";
import { readValueMapping } from "../../Dashboard/ValueMappings";
import {
  ImportObject,
  arrayField,
  asObject,
  numberField,
  objectField,
  textField,
} from "../ImportValues";

/*
 * GRAFANA'S VALUE MAPPINGS (issue #22006): 1 shown as UP, 90 to 100 as FULL,
 * no value as "No reading", each in a colour. A Value widget has the same, so
 * a stat or a singlestat keeps its own.
 *
 * The two agree on the rules: the first that fits a value is in force, both
 * ends of a range are in it, and its colour goes before a threshold's. But
 * Grafana compares a value before its unit multiplies it, OneUptime the
 * number on screen, so a mapping is multiplied as the panel's query is: 1 of
 * a fraction shown in percent is 100.
 */

export interface GrafanaValueMappings {
  // The ones a Value widget can hold, in their order.
  mappings: Array<DashboardValueMapping>;
  /*
   * Whether that is all of them. One by a regular expression is not kept,
   * and as the first that fits is in force, the others would say something
   * else without it: a panel's mappings are kept whole, or not at all.
   */
  isWhole: boolean;
}

/*
 * Grafana's colours by name, each with its shades ("semi-dark-red"): in the
 * colour a colour field offers under that name, so the widget's settings say
 * "Red". It offers no yellow.
 */
export const GRAFANA_COLORS_BY_NAME: Readonly<Record<string, string>> = {
  red: "#ef4444",
  orange: "#d97706",
  yellow: "#eab308",
  green: "#16a34a",
  blue: "#0284c7",
  purple: "#a855f7",
};

const COLOR_SHADE: RegExp = /^(super-light|light|semi-dark|dark)-/;

// The words Grafana's panels start with for no value: nobody chose them.
const GRAFANA_NO_VALUE: string = "N/A";

// A mapping's match for no value, as its versions have written it.
const NO_VALUE_MATCHES: ReadonlyArray<string> = ["null", "nan", "null+nan"];

// Digits a multiplied value keeps: 0.07 of a fraction is 7, not 7.000000000000001.
const SCALED_DIGITS: number = 12;

const readColor: (name: string) => string | undefined = (
  name: string,
): string | undefined => {
  const color: string = name.toLowerCase();
  const hue: string = color.replace(COLOR_SHADE, "");

  if (Object.prototype.hasOwnProperty.call(GRAFANA_COLORS_BY_NAME, hue)) {
    return GRAFANA_COLORS_BY_NAME[hue];
  }

  // A code, "#c4162a" or "rgb(196, 22, 42)"; "text" and "transparent" are none.
  const code: RGB | null = parseColor(color);

  return code ? color : undefined;
};

// What a mapping of either version says: its words and its colour.
const readResult: (
  result: ImportObject | undefined,
) => Pick<DashboardValueMapping, "text" | "color"> = (
  result: ImportObject | undefined,
): Pick<DashboardValueMapping, "text" | "color"> => {
  return {
    text: textField(result, "text") || undefined,
    color: readColor(textField(result, "color")),
  };
};

type ScaleFunction = (value: number | undefined) => number | undefined;

const noValue: (result: ImportObject | undefined) => DashboardValueMapping = (
  result: ImportObject | undefined,
): DashboardValueMapping => {
  return { match: DashboardValueMappingMatch.NoData, ...readResult(result) };
};

// One value: none for a word, which a panel's number never is.
const oneValue: (data: {
  value: number | undefined;
  result: ImportObject | undefined;
  scale: ScaleFunction;
}) => Array<DashboardValueMapping> = (data: {
  value: number | undefined;
  result: ImportObject | undefined;
  scale: ScaleFunction;
}): Array<DashboardValueMapping> => {
  const value: number | undefined = data.scale(data.value);

  return value === undefined
    ? []
    : [
        {
          match: DashboardValueMappingMatch.Value,
          value: String(value),
          ...readResult(data.result),
        },
      ];
};

const oneRange: (data: {
  range: ImportObject | undefined;
  result: ImportObject | undefined;
  scale: ScaleFunction;
}) => DashboardValueMapping = (data: {
  range: ImportObject | undefined;
  result: ImportObject | undefined;
  scale: ScaleFunction;
}): DashboardValueMapping => {
  return {
    match: DashboardValueMappingMatch.Range,
    from: data.scale(numberField(data.range, "from")),
    to: data.scale(numberField(data.range, "to")),
    ...readResult(data.result),
  };
};

// Grafana 8 and after: { type: "value", options: { "1": { text, color } } }.
const readMapping: (
  mapping: ImportObject,
  scale: ScaleFunction,
) => Array<DashboardValueMapping> | null = (
  mapping: ImportObject,
  scale: ScaleFunction,
): Array<DashboardValueMapping> | null => {
  const options: ImportObject | undefined = objectField(mapping, "options");
  const result: ImportObject | undefined = objectField(options, "result");

  switch (textField(mapping, "type")) {
    case "value":
      return Object.keys(options || {})
        .map((value: string): { value: string; result?: ImportObject } => {
          const said: ImportObject | undefined = objectField(options, value);
          return said ? { value, result: said } : { value };
        })
        .sort(
          (
            first: { result?: ImportObject },
            second: { result?: ImportObject },
          ): number => {
            // As Grafana's editor lists them.
            return (
              (numberField(first.result, "index") ?? 0) -
              (numberField(second.result, "index") ?? 0)
            );
          },
        )
        .flatMap(
          (one: {
            value: string;
            result?: ImportObject;
          }): Array<DashboardValueMapping> => {
            return oneValue({
              value: numberField({ value: one.value }, "value"),
              result: one.result,
              scale,
            });
          },
        );

    case "range":
      return [oneRange({ range: options, result, scale })];

    case "special":
      // The others, true, false and empty, are no number.
      return NO_VALUE_MATCHES.includes(textField(options, "match"))
        ? [noValue(result)]
        : [];

    // Before Grafana 8: { type: 1, value: "1", text } and { type: 2, from, to, text }.
    case "1":
      return NO_VALUE_MATCHES.includes(textField(mapping, "value"))
        ? [noValue(mapping)]
        : oneValue({
            value: numberField(mapping, "value"),
            result: mapping,
            scale,
          });

    case "2":
      return NO_VALUE_MATCHES.includes(textField(mapping, "from"))
        ? [noValue(mapping)]
        : [oneRange({ range: mapping, result: mapping, scale })];

    default:
      return null;
  }
};

/*
 * An old singlestat's, in lists of their own: its value maps or its range
 * maps, whichever it is set to use.
 */
const readLegacyMappings: (panel: ImportObject) => Array<ImportObject> = (
  panel: ImportObject,
): Array<ImportObject> => {
  const areRanges: boolean = numberField(panel, "mappingType") === 2;

  return arrayField(panel, areRanges ? "rangeMaps" : "valueMaps").map(
    (map: unknown): ImportObject => {
      return { ...asObject(map), type: areRanges ? 2 : 1 };
    },
  );
};

export const convertGrafanaValueMappings: (data: {
  panel: ImportObject;
  multiplyBy: number;
}) => GrafanaValueMappings = (data: {
  panel: ImportObject;
  multiplyBy: number;
}): GrafanaValueMappings => {
  const scale: ScaleFunction = (
    value: number | undefined,
  ): number | undefined => {
    return value === undefined
      ? undefined
      : Number((value * data.multiplyBy).toPrecision(SCALED_DIGITS));
  };

  const read: Array<Array<DashboardValueMapping> | null> = [
    ...arrayField(
      objectField(objectField(data.panel, "fieldConfig"), "defaults"),
      "mappings",
    ),
    ...(textField(data.panel, "type") === "singlestat"
      ? readLegacyMappings(data.panel)
      : []),
  ].map((mapping: unknown): Array<DashboardValueMapping> | null => {
    return readMapping(asObject(mapping) || {}, scale);
  });

  return {
    mappings: read
      .flatMap(
        (
          mappings: Array<DashboardValueMapping> | null,
        ): Array<DashboardValueMapping> => {
          return mappings || [];
        },
      )
      .map(readValueMapping)
      .filter(
        (
          mapping: DashboardValueMapping | null,
        ): mapping is DashboardValueMapping => {
          return (
            mapping !== null &&
            !(
              mapping.match === DashboardValueMappingMatch.NoData &&
              mapping.text === GRAFANA_NO_VALUE &&
              !mapping.color
            )
          );
        },
      ),
    isWhole: !read.includes(null),
  };
};
