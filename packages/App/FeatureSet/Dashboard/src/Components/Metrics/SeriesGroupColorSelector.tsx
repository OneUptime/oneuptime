import React, { FunctionComponent, ReactElement, useState } from "react";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import SeriesColorSelector, {
  SERIES_COLOR_SWATCHES,
} from "./SeriesColorSelector";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  getSeriesGroupValueForReader,
  getSeriesGroupValueFromReader,
  UNSET_GROUP_VALUE,
} from "./SeriesNameForReader";

export interface ComponentProps {
  // Attribute keys the query groups by (e.g. ["service.name"]).
  groupByKeys: Array<string>;
  // Discovered distinct values per group key (best-effort, may be partial).
  valueSuggestions: Record<string, Array<string>>;
  // Group keys whose values are currently being fetched.
  loadingKeys: Array<string>;
  // Current pins, keyed by the "key=value" segment (see MetricQueryConfigData).
  value: Record<string, string>;
  onChange: (colorsByGroup: Record<string, string>) => void;
  // Replaces the default help text under "Group colors".
  description?: string | undefined;
  /*
   * Offer the empty-group value as a pin (default true). Off for a split
   * whose series are never empty, where it would only mislead.
   */
  offerEmptyGroupValue?: boolean | undefined;
}

/*
 * The value MetricCharts names a null/empty group by, "(unset)" on every
 * board (UNSET_GROUP_VALUE). Offered as a pinnable option so those series
 * can be colored too. A pin keeps it so, whatever the reader's language:
 * a chart matches its series by it. The reader reads and types their own
 * word for it (#7523).
 */

/*
 * Per-group color editor for GROUP-BY queries. Cardinality-safe: it renders one
 * row per PINNED value (not per discovered value, which can be hundreds), plus
 * an autocomplete "add" control fed by discovered values. Pins are keyed by the
 * exact "key=value" segment MetricCharts emits, so a pin on service.name=api
 * colors every series whose composed name contains that segment (works for
 * multi-key group-bys too).
 */
const SeriesGroupColorSelector: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const idPrefix: string = React.useId();
  // Per-key text buffer for the "add value" input.
  const [drafts, setDrafts] = useState<Record<string, string>>({});

  const segmentsForKey: (key: string) => Array<string> = (
    key: string,
  ): Array<string> => {
    const prefix: string = `${key}=`;
    return Object.keys(props.value)
      .filter((segment: string): boolean => {
        return segment.startsWith(prefix);
      })
      .sort();
  };

  const valueOfSegment: (key: string, segment: string) => string = (
    key: string,
    segment: string,
  ): string => {
    return segment.slice(key.length + 1);
  };

  const setSegment: (segment: string, color: string | undefined) => void = (
    segment: string,
    color: string | undefined,
  ): void => {
    const next: Record<string, string> = { ...props.value };
    if (color) {
      next[segment] = color;
    } else {
      delete next[segment];
    }
    props.onChange(next);
  };

  const addValue: (key: string) => void = (key: string): void => {
    // The reader's word for an empty group is pinned as "(unset)".
    const raw: string = getSeriesGroupValueFromReader(
      (drafts[key] || "").trim(),
      translator,
    );
    setDrafts((d: Record<string, string>) => {
      return { ...d, [key]: "" };
    });
    if (!raw) {
      return;
    }
    const segment: string = `${key}=${raw}`;
    if (props.value[segment]) {
      return;
    }
    // Default a new pin to a palette color, rotating by how many exist.
    const existingCount: number = segmentsForKey(key).length;
    const defaultColor: string =
      SERIES_COLOR_SWATCHES[existingCount % SERIES_COLOR_SWATCHES.length]!.hex;
    setSegment(segment, defaultColor);
  };

  return (
    <div className="space-y-3">
      <div>
        <label
          id={`${idPrefix}-title`}
          className="block text-xs font-medium text-gray-500 mb-1"
        >
          {translator.translateText("Group colors")}
        </label>
        <p className="text-xs text-gray-500">
          {translator.translateText(
            props.description ||
              "Pin a color to specific group values. Unpinned groups use the series color or theme palette.",
          )}
        </p>
        {props.groupByKeys.length > 1 && (
          <p className="text-xs text-gray-500 mt-1">
            {translator.translateText(
              "A pin on one attribute value applies to every series containing it.",
            )}
          </p>
        )}
      </div>

      {props.groupByKeys.map((key: string, index: number): ReactElement => {
        const isLoading: boolean = props.loadingKeys.includes(key);
        const pinnedSegments: Array<string> = segmentsForKey(key);
        const pinnedValues: Set<string> = new Set<string>(
          pinnedSegments.map((segment: string): string => {
            return valueOfSegment(key, segment);
          }),
        );
        const suggestions: Array<string> = props.valueSuggestions[key] || [];
        const datalistId: string = `${idPrefix}-${key}`;
        const availableSuggestions: Array<string> = [
          ...(props.offerEmptyGroupValue === false ? [] : [UNSET_GROUP_VALUE]),
          ...suggestions,
        ].filter((v: string): boolean => {
          return !pinnedValues.has(v);
        });

        return (
          <div
            key={key}
            className="rounded-lg border border-gray-200 bg-white p-3"
          >
            <div className="flex items-center gap-2 mb-2">
              <span
                id={`${idPrefix}-key-${index}`}
                className="font-mono text-xs font-medium text-gray-700"
              >
                {key}
              </span>
              {isLoading && (
                <span className="text-xs text-gray-500">
                  {translator.translateText("loading values…")}
                </span>
              )}
            </div>

            {pinnedSegments.length > 0 ? (
              <div className="space-y-2 mb-2">
                {pinnedSegments.map((segment: string): ReactElement => {
                  // The pin's value as the reader reads it; the pin keeps its own.
                  const val: string = getSeriesGroupValueForReader(
                    valueOfSegment(key, segment),
                    translator,
                  );
                  return (
                    <div key={segment} className="flex items-center gap-2">
                      <div className="min-w-0 flex-1">
                        <SeriesColorSelector
                          compact={true}
                          hideAuto={true}
                          label={val}
                          value={props.value[segment]}
                          onChange={(color: string | undefined) => {
                            setSegment(segment, color);
                          }}
                        />
                      </div>
                      <button
                        type="button"
                        title={translator.translateTemplate(
                          "Remove {{value}}",
                          {
                            value: val,
                          },
                        )}
                        aria-label={translator.translateTemplate(
                          "Remove {{value}}",
                          { value: val },
                        )}
                        onClick={() => {
                          setSegment(segment, undefined);
                        }}
                        className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-red-50 hover:text-red-500"
                      >
                        <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  );
                })}
              </div>
            ) : (
              <p className="text-xs italic text-gray-500 mb-2">
                {translator.translateText("No pinned values yet.")}
              </p>
            )}

            <div className="flex items-center gap-2">
              <input
                type="text"
                // "Group colors service.name"
                aria-labelledby={`${idPrefix}-title ${idPrefix}-key-${index}`}
                list={datalistId}
                value={drafts[key] || ""}
                placeholder={translator.translateText(
                  suggestions.length > 0
                    ? "Pick or type a value…"
                    : "Type a group value…",
                )}
                spellCheck={false}
                onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                  const next: string = e.target.value;
                  setDrafts((d: Record<string, string>) => {
                    return { ...d, [key]: next };
                  });
                }}
                onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    addValue(key);
                  }
                }}
                className="h-7 flex-1 rounded-md border border-gray-200 bg-white px-2 text-xs text-gray-700 placeholder-gray-400 focus:border-indigo-400 focus:outline-none focus:ring-1 focus:ring-indigo-400"
              />
              <datalist id={datalistId}>
                {availableSuggestions.map((v: string) => {
                  // Picked, the reader's word is pinned as "(unset)" (addValue).
                  return (
                    <option
                      key={v}
                      value={getSeriesGroupValueForReader(v, translator)}
                    />
                  );
                })}
              </datalist>
              <button
                type="button"
                onClick={() => {
                  addValue(key);
                }}
                className="inline-flex h-7 items-center gap-1 rounded-md border border-gray-200 bg-white px-2.5 text-xs font-medium text-gray-700 transition-colors hover:bg-gray-50 hover:text-gray-900"
              >
                <Icon icon={IconProp.Add} className="h-3 w-3" />
                {translator.translateText("Add")}
              </button>
            </div>
          </div>
        );
      })}
    </div>
  );
};

export default SeriesGroupColorSelector;
