import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import { JSONObject } from "Common/Types/JSON";
import Dictionary from "Common/Types/Dictionary";
import API from "Common/UI/Utils/API/API";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import CollapsibleSection from "Common/UI/Components/CollapsibleSection/CollapsibleSection";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import DictionaryForm from "Common/UI/Components/Dictionary/Dictionary";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import SeriesColorSelector from "../../Metrics/SeriesColorSelector";
import SeriesGroupColorSelector from "../../Metrics/SeriesGroupColorSelector";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  ParsedTraceFilterExpression,
  joinAttributeFilters,
  parseTraceFilterExpression,
} from "../Utils/TelemetryFilterExpression";

export interface ComponentProps {
  component: DashboardBaseComponent;
  onChange: (component: DashboardBaseComponent) => void;
  /*
   * "chart" (default) splits spans into series; "table" breaks them into
   * rows. The query inputs are identical — only the group-by/limit wording
   * changes — so the trace chart and trace table widgets share this editor.
   */
  mode?: "chart" | "table" | undefined;
}

interface TraceChartArguments {
  spanNameContains?: string | undefined;
  attributeFilters?: string | Record<string, DictionaryEntryValue> | undefined;
  groupByAttribute?: string | undefined;
  topLimit?: number | undefined;
  includeChildSpans?: boolean | undefined;
  color?: string | undefined;
  colorsByGroup?: Record<string, string> | undefined;
}

/*
 * Built-in split dimensions the trace analytics endpoint understands as
 * top-level columns (everything else is treated as a span attribute key).
 * primaryEntityId is intentionally omitted from the picker — it's an opaque
 * internal id; widgets saved with it keep working via the "current value is
 * always an option" logic below.
 */
const SPECIAL_SPLIT_OPTIONS: Array<DropdownOption> = [
  { label: "Span Name", value: "name" },
  { label: "Status Code", value: "statusCode" },
  { label: "Span Kind", value: "kind" },
];

const SPECIAL_SPLIT_VALUES: Array<string> = SPECIAL_SPLIT_OPTIONS.map(
  (option: DropdownOption): string => {
    return String(option.value);
  },
);

// "key=value; key2=value2" (legacy storage) → key/value record.
function legacyStringToRecord(raw: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const pair of raw.split(";")) {
    const eqIndex: number = pair.indexOf("=");
    if (eqIndex <= 0) {
      continue;
    }
    const key: string = pair.substring(0, eqIndex).trim();
    const value: string = pair.substring(eqIndex + 1).trim();
    if (key && value) {
      out[key] = value;
    }
  }
  return out;
}

/*
 * Seed the DictionaryForm from whatever shape the widget was saved with:
 * a legacy "k=v; k2=v2" string or the structured record we now write.
 */
function toFilterDictionary(
  raw: TraceChartArguments["attributeFilters"],
): Dictionary<DictionaryEntryValue> {
  if (!raw) {
    return {};
  }
  if (typeof raw === "string") {
    return legacyStringToRecord(raw) as Dictionary<DictionaryEntryValue>;
  }
  const out: Dictionary<DictionaryEntryValue> = {};
  for (const key of Object.keys(raw)) {
    const value: DictionaryEntryValue | undefined = raw[key];
    if (value === undefined || value === null) {
      continue;
    }
    out[key] = value;
  }
  return out;
}

interface FieldProps {
  title: string;
  description: string;
  // The id of its box, when it has one: the title names it.
  htmlFor?: string | undefined;
  children: ReactElement;
}

/*
 * Label + help text wrapper. Defined at module scope (not inside the editor)
 * so its identity is stable across re-renders — a nested component would
 * remount its children on every keystroke and drop input focus.
 */
const Field: FunctionComponent<FieldProps> = (
  props: FieldProps,
): ReactElement => {
  return (
    <div>
      <label
        htmlFor={props.htmlFor}
        className="block text-sm font-medium text-gray-700"
      >
        {props.title}
      </label>
      <p className="mt-1 text-xs text-gray-500">{props.description}</p>
      <div className="mt-2">{props.children}</div>
    </div>
  );
};

const TraceChartQueryEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const fieldsId: string = useId();
  const args: TraceChartArguments =
    (props.component.arguments as unknown as TraceChartArguments) || {};

  const isTable: boolean = props.mode === "table";

  const [attributeKeys, setAttributeKeys] = useState<Array<string>>([]);
  const [attributeKeysLoading, setAttributeKeysLoading] =
    useState<boolean>(false);
  const [valueSuggestions, setValueSuggestions] = useState<
    Record<string, Array<string>>
  >({});
  const [loadingValueKeys, setLoadingValueKeys] = useState<Array<string>>([]);
  const [filterExpression, setFilterExpression] = useState<string>("");
  const [filterFormVersion, setFilterFormVersion] = useState<number>(0);
  const attributeKeysRequestedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  // Span attribute keys are project-global, so load them once on mount.
  useEffect(() => {
    if (attributeKeysRequestedRef.current) {
      return;
    }
    attributeKeysRequestedRef.current = true;

    const loadKeys: () => Promise<void> = async (): Promise<void> => {
      try {
        setAttributeKeysLoading(true);
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/traces/get-attributes",
            ),
            data: {},
            headers: { ...ModelAPI.getCommonHeaders() },
          });
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }
        setAttributeKeys((response.data["attributes"] || []) as Array<string>);
      } catch {
        // Autocomplete is best-effort — allow a manual retry on remount.
        attributeKeysRequestedRef.current = false;
      } finally {
        setAttributeKeysLoading(false);
      }
    };

    void loadKeys();
  }, []);

  type LoadValuesFunction = (attributeKey: string) => Promise<void>;

  const loadAttributeValues: LoadValuesFunction = async (
    attributeKey: string,
  ): Promise<void> => {
    if (
      !attributeKey ||
      valueSuggestions[attributeKey] ||
      loadingValueKeys.includes(attributeKey)
    ) {
      return;
    }

    setLoadingValueKeys((prev: Array<string>): Array<string> => {
      return [...prev, attributeKey];
    });

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/telemetry/traces/get-attribute-values",
          ),
          data: { attributeKey },
          headers: { ...ModelAPI.getCommonHeaders() },
        });
      if (response instanceof HTTPErrorResponse) {
        throw response;
      }
      const values: Array<string> = (response.data["values"] ||
        []) as Array<string>;
      setValueSuggestions(
        (
          prev: Record<string, Array<string>>,
        ): Record<string, Array<string>> => {
          return { ...prev, [attributeKey]: values };
        },
      );
    } catch {
      // best-effort
    } finally {
      setLoadingValueKeys((prev: Array<string>): Array<string> => {
        return prev.filter((key: string): boolean => {
          return key !== attributeKey;
        });
      });
    }
  };

  type WriteArgsFunction = (patch: Partial<TraceChartArguments>) => void;

  const writeArgs: WriteArgsFunction = (
    patch: Partial<TraceChartArguments>,
  ): void => {
    const currentArgs: JSONObject =
      (props.component.arguments as JSONObject) || {};
    const nextArgs: JSONObject = {
      ...currentArgs,
      ...(patch as unknown as JSONObject),
    };
    // Drop keys explicitly cleared so the saved widget stays tidy.
    for (const key of Object.keys(patch)) {
      if ((patch as JSONObject)[key] === undefined) {
        delete nextArgs[key];
      }
    }
    props.onChange({
      ...props.component,
      arguments: nextArgs,
    } as DashboardBaseComponent);
  };

  const currentGroupBy: string = (args.groupByAttribute || "").trim();

  /*
   * A split by span status keeps each status's own color, so the lead color
   * does not apply (see resolveTraceSeriesColor). Pins still work, keyed by
   * the stored value, which the chart itself now names — so suggest those.
   */
  const isStatusSplit: boolean = currentGroupBy === "statusCode";
  const pinValueSuggestions: Record<string, Array<string>> = isStatusSplit
    ? { ...valueSuggestions, statusCode: ["0", "1", "2"] }
    : valueSuggestions;

  /*
   * Load value suggestions for the split attribute so the per-series color
   * pin editor can autocomplete. Special columns (name/statusCode/kind) are
   * skipped — the values endpoint only knows span attributes; pins on those
   * dimensions can still be typed by hand.
   */
  useEffect(() => {
    if (
      isTable ||
      !currentGroupBy ||
      SPECIAL_SPLIT_VALUES.includes(currentGroupBy)
    ) {
      return;
    }
    void loadAttributeValues(currentGroupBy);
  }, [currentGroupBy, isTable]);

  const splitOptions: Array<DropdownOption> = [
    ...SPECIAL_SPLIT_OPTIONS,
    ...attributeKeys
      .filter((key: string): boolean => {
        return !SPECIAL_SPLIT_VALUES.includes(key);
      })
      .map((key: string): DropdownOption => {
        return { label: key, value: key };
      }),
  ];

  /*
   * Keep a previously-saved split value selectable even if the attribute
   * list hasn't loaded yet (or no longer reports that key).
   */
  if (
    currentGroupBy &&
    !splitOptions.some((option: DropdownOption): boolean => {
      return String(option.value) === currentGroupBy;
    })
  ) {
    splitOptions.push({ label: currentGroupBy, value: currentGroupBy });
  }

  const selectedSplitOption: DropdownOption | undefined = splitOptions.find(
    (option: DropdownOption): boolean => {
      return String(option.value) === currentGroupBy;
    },
  );

  return (
    <>
      <CollapsibleSection
        title="Query"
        description={
          isTable
            ? "Choose which spans to tabulate and which dimension to break them into rows by."
            : "Choose which spans to chart and how to split them into series."
        }
        variant="bordered"
        defaultCollapsed={false}
      >
        <div className="space-y-5">
          <div
            className="rounded-md border border-gray-200 bg-gray-50/60 p-3"
            data-testid="trace-chart-filter-expression"
          >
            <label
              htmlFor={`${fieldsId}-expression`}
              className="block text-xs font-medium text-gray-700"
            >
              {translator.translateText("Traces Explorer filter expression")}
            </label>
            <p className="mt-0.5 text-xs text-gray-500">
              {translator.translateText(
                "Paste or type a Traces Explorer query such as name:checkout @http.status_code:>=500 @service.name:api* and apply it.",
              )}
            </p>
            <div className="mt-2 flex items-center gap-2">
              <div className="flex-1">
                <Input
                  id={`${fieldsId}-expression`}
                  value={filterExpression}
                  placeholder={translator.translateTemplate(
                    "e.g. {{example}}",
                    {
                      example:
                        "name:checkout @http.status_code:>=500 @service.name:api*",
                    },
                  )}
                  isPlaceholderTranslated={true}
                  dataTestId="trace-chart-filter-expression-input"
                  onChange={(value: string): void => {
                    setFilterExpression(value);
                  }}
                  onEnterPress={() => {
                    const trimmed: string = filterExpression.trim();
                    if (!trimmed) {
                      return;
                    }
                    const parsed: ParsedTraceFilterExpression =
                      parseTraceFilterExpression(trimmed);
                    const mergedAttributes: Dictionary<DictionaryEntryValue> =
                      joinAttributeFilters(
                        toFilterDictionary(args.attributeFilters),
                        parsed.attributeFilters,
                      );
                    writeArgs({
                      ...(parsed.spanNameContains
                        ? { spanNameContains: parsed.spanNameContains }
                        : {}),
                      ...(Object.keys(mergedAttributes).length > 0
                        ? {
                            attributeFilters: mergedAttributes as Record<
                              string,
                              DictionaryEntryValue
                            >,
                          }
                        : {}),
                    });
                    setFilterExpression("");
                    setFilterFormVersion((prev: number): number => {
                      return prev + 1;
                    });
                  }}
                />
              </div>
              <Button
                title="Apply Filter"
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                disabled={!filterExpression.trim()}
                dataTestId="trace-chart-filter-expression-apply"
                onClick={() => {
                  const trimmed: string = filterExpression.trim();
                  if (!trimmed) {
                    return;
                  }
                  const parsed: ParsedTraceFilterExpression =
                    parseTraceFilterExpression(trimmed);
                  const mergedAttributes: Dictionary<DictionaryEntryValue> =
                    joinAttributeFilters(
                      toFilterDictionary(args.attributeFilters),
                      parsed.attributeFilters,
                    );
                  writeArgs({
                    ...(parsed.spanNameContains
                      ? { spanNameContains: parsed.spanNameContains }
                      : {}),
                    ...(Object.keys(mergedAttributes).length > 0
                      ? {
                          attributeFilters: mergedAttributes as Record<
                            string,
                            DictionaryEntryValue
                          >,
                        }
                      : {}),
                  });
                  setFilterExpression("");
                  setFilterFormVersion((prev: number): number => {
                    return prev + 1;
                  });
                }}
              />
            </div>
          </div>

          <Field
            title="Span name contains"
            description="Optional. Only include spans whose name contains this text."
            htmlFor={`${fieldsId}-span-name`}
          >
            <Input
              id={`${fieldsId}-span-name`}
              value={args.spanNameContains || ""}
              placeholder="/Shipment/ShipShipment"
              onChange={(value: string): void => {
                writeArgs({
                  spanNameContains: value.trim() ? value : undefined,
                });
              }}
            />
          </Field>

          <Field
            title="Filter to spans"
            description="Optional. Filter spans using attribute operators (=, !=, contains, matches, >, <). Leave empty to include all spans."
          >
            <DictionaryForm
              key={`${props.component.componentId.toString()}-trace-filters-${filterFormVersion}`}
              initialValue={toFilterDictionary(args.attributeFilters)}
              keys={attributeKeys}
              isLoadingKeys={attributeKeysLoading}
              valueSuggestions={valueSuggestions}
              loadingValueKeys={loadingValueKeys}
              addButtonSuffix="Filter"
              keyPlaceholder="attribute (e.g. url.host)"
              valuePlaceholder="value"
              enableOperators={true}
              joinsRowsOnOneKey={true}
              onKeySelected={(attributeKey: string): void => {
                void loadAttributeValues(attributeKey);
              }}
              onChange={(value: Dictionary<DictionaryEntryValue>): void => {
                const hasEntries: boolean =
                  Boolean(value) && Object.keys(value).length > 0;
                writeArgs({
                  attributeFilters: hasEntries
                    ? (value as unknown as Record<string, DictionaryEntryValue>)
                    : undefined,
                });
              }}
            />
          </Field>

          <Field
            title={isTable ? "Group rows by" : "Split into series by"}
            description={
              isTable
                ? "Required. One row per value of this dimension (e.g. span name, status, or an attribute)."
                : "Optional. Draw one line or bar per value of this dimension. Leave empty for a single series."
            }
            htmlFor={`${fieldsId}-split`}
          >
            <Dropdown
              inputId={`${fieldsId}-split`}
              options={splitOptions}
              isMultiSelect={false}
              value={selectedSplitOption}
              placeholder="Search attributes…"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                const next: string =
                  value === null || value === undefined ? "" : String(value);
                writeArgs({ groupByAttribute: next ? next : undefined });
              }}
            />
          </Field>

          {currentGroupBy ? (
            <Field
              title={isTable ? "Max rows" : "Max series"}
              description={
                isTable
                  ? "Cap on how many rows to show. Defaults to 10."
                  : "Cap on how many series to show when split. Defaults to 10."
              }
              htmlFor={`${fieldsId}-limit`}
            >
              <Input
                id={`${fieldsId}-limit`}
                type={InputType.NUMBER}
                value={
                  args.topLimit === undefined ? "10" : String(args.topLimit)
                }
                placeholder="10"
                onChange={(value: string): void => {
                  const parsed: number = parseInt(value, 10);
                  writeArgs({
                    topLimit:
                      value.trim() === "" || isNaN(parsed) ? undefined : parsed,
                  });
                }}
              />
            </Field>
          ) : (
            <></>
          )}

          <Toggle
            title="Include child spans"
            description="Off by default, so counts match the traces explorer (root spans only). Turn on to count every span."
            value={Boolean(args.includeChildSpans)}
            onChange={(checked: boolean): void => {
              writeArgs({ includeChildSpans: checked });
            }}
          />
        </div>
      </CollapsibleSection>

      {/*
       * Colors only apply to the chart widget — the trace table renders rows,
       * not series.
       */}
      {!isTable && (
        <div className="mt-3">
          <CollapsibleSection
            title="Colors"
            description="Choose colors for the chart series."
            variant="bordered"
            defaultCollapsed={true}
          >
            <div className="space-y-5">
              {isStatusSplit ? (
                <p
                  className="text-xs text-gray-500"
                  data-testid="trace-chart-status-split-colors"
                >
                  {translator.translateText(
                    "A split by status keeps each status's own color: Unset green, Ok cyan, Error red. To change one, pin its stored value below: 0 for Unset, 1 for Ok, 2 for Error.",
                  )}
                </p>
              ) : (
                <SeriesColorSelector
                  label={
                    currentGroupBy ? "Default series color" : "Series color"
                  }
                  description={
                    currentGroupBy
                      ? "Colors the first unpinned series; the rest use the theme palette."
                      : "Pick a color for the series, or leave on Auto to use the theme palette."
                  }
                  value={args.color}
                  onChange={(color: string | undefined): void => {
                    writeArgs({ color });
                  }}
                />
              )}

              {currentGroupBy ? (
                <SeriesGroupColorSelector
                  groupByKeys={[currentGroupBy]}
                  valueSuggestions={pinValueSuggestions}
                  loadingKeys={loadingValueKeys}
                  description={
                    isStatusSplit
                      ? "Pin a color to a status value. Unpinned statuses keep their own color."
                      : undefined
                  }
                  offerEmptyGroupValue={!isStatusSplit}
                  value={args.colorsByGroup || {}}
                  onChange={(colorsByGroup: Record<string, string>): void => {
                    writeArgs({
                      colorsByGroup:
                        Object.keys(colorsByGroup).length > 0
                          ? colorsByGroup
                          : undefined,
                    });
                  }}
                />
              ) : (
                <></>
              )}
            </div>
          </CollapsibleSection>
        </div>
      )}
    </>
  );
};

export default TraceChartQueryEditor;
