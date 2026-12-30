import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import Dictionary from "Common/Types/Dictionary";
import QueryOperator from "Common/Types/BaseDatabase/QueryOperator";
import { JSONObject } from "Common/Types/JSON";
import {
  LogFilter,
  queryStringToFilter,
} from "Common/Types/Log/LogQueryToFilter";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import CollapsibleSection from "Common/UI/Components/CollapsibleSection/CollapsibleSection";
import DictionaryForm from "Common/UI/Components/Dictionary/Dictionary";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import Input from "Common/UI/Components/Input/Input";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  ParsedLogFilterExpression,
  joinAttributeFilters,
  parseLogFilterExpression,
} from "../Utils/TelemetryFilterExpression";

export interface ComponentProps {
  component: DashboardBaseComponent;
  onChange: (component: DashboardBaseComponent) => void;
}

interface LogChartArguments {
  bodyContains?: string | undefined;
  severityFilters?: Array<string> | undefined;
  attributeFilters?: Record<string, DictionaryEntryValue> | undefined;
  attributeFilterQuery?: string | undefined;
}

function toFilterDictionary(
  args: LogChartArguments,
): Dictionary<DictionaryEntryValue> {
  if (args.attributeFilters !== undefined) {
    const structuredFilters: Dictionary<DictionaryEntryValue> = {};

    for (const [key, value] of Object.entries(args.attributeFilters)) {
      if (value !== undefined && value !== null) {
        structuredFilters[key] = value;
      }
    }

    return structuredFilters;
  }

  if (!args.attributeFilterQuery?.trim()) {
    return {};
  }

  const parsedFilter: LogFilter = queryStringToFilter(
    args.attributeFilterQuery.trim(),
  );
  const legacyFilters: Dictionary<DictionaryEntryValue> = {};

  for (const [key, value] of Object.entries(parsedFilter.attributes || {})) {
    if (
      typeof value === "string" ||
      typeof value === "number" ||
      typeof value === "boolean" ||
      value instanceof QueryOperator
    ) {
      legacyFilters[key] = value;
    } else if (Array.isArray(value)) {
      // Several filters on one attribute: a row each (joinsRowsOnOneKey).
      legacyFilters[key] = value as unknown as DictionaryEntryValue;
    }
  }

  return legacyFilters;
}

const LogChartQueryEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const filterExpressionId: string = useId();
  const args: LogChartArguments =
    (props.component.arguments as unknown as LogChartArguments) || {};
  const [filterExpression, setFilterExpression] = useState<string>("");
  const [filterFormVersion, setFilterFormVersion] = useState<number>(0);

  const [attributeKeys, setAttributeKeys] = useState<Array<string>>([]);
  const [attributeKeysLoading, setAttributeKeysLoading] =
    useState<boolean>(false);
  const [valueSuggestions, setValueSuggestions] = useState<
    Record<string, Array<string>>
  >({});
  const [loadingValueKeys, setLoadingValueKeys] = useState<Array<string>>([]);
  const attributeKeysRequestedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const valueRequestSequenceRef: React.MutableRefObject<
    Record<string, number>
  > = useRef<Record<string, number>>({});
  const valueSearchTimeoutsRef: React.MutableRefObject<
    Record<string, ReturnType<typeof setTimeout>>
  > = useRef<Record<string, ReturnType<typeof setTimeout>>>({});
  const initialAttributeFilterKeysRef: React.MutableRefObject<Array<string>> =
    useRef<Array<string>>(Object.keys(toFilterDictionary(args)));

  useEffect(() => {
    if (attributeKeysRequestedRef.current) {
      return;
    }
    attributeKeysRequestedRef.current = true;

    const loadAttributeKeys: () => Promise<void> = async (): Promise<void> => {
      try {
        setAttributeKeysLoading(true);
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/logs/get-attributes",
            ),
            data: {},
            headers: { ...ModelAPI.getCommonHeaders() },
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        setAttributeKeys((response.data["attributes"] || []) as Array<string>);
      } catch {
        // Suggestions are best-effort; users can always type a key manually.
        attributeKeysRequestedRef.current = false;
      } finally {
        setAttributeKeysLoading(false);
      }
    };

    void loadAttributeKeys();
  }, []);

  type LoadAttributeValuesFunction = (
    attributeKey: string,
    searchText?: string | undefined,
  ) => Promise<void>;

  const loadAttributeValues: LoadAttributeValuesFunction = useCallback(
    async (
      attributeKey: string,
      searchText?: string | undefined,
    ): Promise<void> => {
      if (!attributeKey) {
        return;
      }

      const requestSequence: number =
        (valueRequestSequenceRef.current[attributeKey] || 0) + 1;
      valueRequestSequenceRef.current[attributeKey] = requestSequence;

      setLoadingValueKeys((currentKeys: Array<string>): Array<string> => {
        return currentKeys.includes(attributeKey)
          ? currentKeys
          : [...currentKeys, attributeKey];
      });

      try {
        const trimmedSearchText: string = searchText?.trim() || "";
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/logs/get-attribute-values",
            ),
            data: {
              attributeKey,
              ...(trimmedSearchText ? { searchText: trimmedSearchText } : {}),
            },
            headers: { ...ModelAPI.getCommonHeaders() },
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (valueRequestSequenceRef.current[attributeKey] !== requestSequence) {
          return;
        }

        const values: Array<string> = (response.data["values"] ||
          []) as Array<string>;
        setValueSuggestions(
          (
            currentSuggestions: Record<string, Array<string>>,
          ): Record<string, Array<string>> => {
            return { ...currentSuggestions, [attributeKey]: values };
          },
        );
      } catch {
        // Suggestions are best-effort; users can always type a value manually.
      } finally {
        if (valueRequestSequenceRef.current[attributeKey] === requestSequence) {
          setLoadingValueKeys((currentKeys: Array<string>): Array<string> => {
            return currentKeys.filter((key: string): boolean => {
              return key !== attributeKey;
            });
          });
        }
      }
    },
    [],
  );

  useEffect(() => {
    for (const attributeKey of initialAttributeFilterKeysRef.current) {
      void loadAttributeValues(attributeKey);
    }
  }, [loadAttributeValues]);

  useEffect(() => {
    return (): void => {
      for (const timeout of Object.values(valueSearchTimeoutsRef.current)) {
        clearTimeout(timeout);
      }
    };
  }, []);

  const writeAttributeFilters: (
    value: Dictionary<DictionaryEntryValue>,
  ) => void = (value: Dictionary<DictionaryEntryValue>): void => {
    const nextArguments: JSONObject = {
      ...((props.component.arguments as JSONObject) || {}),
    };

    if (Object.keys(value).length > 0) {
      nextArguments["attributeFilters"] = value as unknown as JSONObject;
    } else {
      delete nextArguments["attributeFilters"];
    }

    // Once the structured editor changes, the legacy query must not win back.
    delete nextArguments["attributeFilterQuery"];

    props.onChange({
      ...props.component,
      arguments: nextArguments,
    } as DashboardBaseComponent);
  };

  const applyExplorerFilterExpression: () => void = (): void => {
    const trimmed: string = filterExpression.trim();
    if (!trimmed) {
      return;
    }

    const parsed: ParsedLogFilterExpression = parseLogFilterExpression(trimmed);
    const nextArguments: JSONObject = {
      ...((props.component.arguments as JSONObject) || {}),
    };

    if (parsed.bodyContains) {
      nextArguments["bodyContains"] = parsed.bodyContains;
    }

    if (parsed.severityFilters && parsed.severityFilters.length > 0) {
      nextArguments["severityFilters"] = parsed.severityFilters;
    }

    const mergedAttributes: Dictionary<DictionaryEntryValue> =
      joinAttributeFilters(toFilterDictionary(args), parsed.attributeFilters);

    if (Object.keys(mergedAttributes).length > 0) {
      nextArguments["attributeFilters"] =
        mergedAttributes as unknown as JSONObject;
    }

    delete nextArguments["attributeFilterQuery"];

    props.onChange({
      ...props.component,
      arguments: nextArguments,
    } as DashboardBaseComponent);

    setFilterExpression("");
    setFilterFormVersion((prev: number): number => {
      return prev + 1;
    });
  };

  return (
    <CollapsibleSection
      title="Attribute Filters"
      description="Filter logs with Logs Explorer syntax (body search, severity, wildcards) or structured attribute operators. Leave empty to include all logs."
      variant="bordered"
      defaultCollapsed={false}
    >
      <div className="space-y-4">
        <div
          className="rounded-md border border-gray-200 bg-gray-50/60 p-3"
          data-testid="log-chart-filter-expression"
        >
          <label
            htmlFor={filterExpressionId}
            className="block text-xs font-medium text-gray-700"
          >
            {translator.translateText("Logs Explorer filter expression")}
          </label>
          <p className="mt-0.5 text-xs text-gray-500">
            {translator.translateText(
              'Paste or type a Logs Explorer query such as severity:error @service.name:api* "failed" and apply it to this chart.',
            )}
          </p>
          <div className="mt-2 flex items-center gap-2">
            <div className="flex-1">
              <Input
                id={filterExpressionId}
                value={filterExpression}
                placeholder={translator.translateTemplate("e.g. {{example}}", {
                  example: 'severity:error @service.name:api* "failed"',
                })}
                isPlaceholderTranslated={true}
                dataTestId="log-chart-filter-expression-input"
                onChange={(value: string): void => {
                  setFilterExpression(value);
                }}
                onEnterPress={applyExplorerFilterExpression}
              />
            </div>
            <Button
              title="Apply Filter"
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Small}
              disabled={!filterExpression.trim()}
              dataTestId="log-chart-filter-expression-apply"
              onClick={applyExplorerFilterExpression}
            />
          </div>
        </div>

        <DictionaryForm
          key={`${props.component.componentId.toString()}-log-chart-attribute-filters-${filterFormVersion}`}
          initialValue={toFilterDictionary(args)}
          keys={attributeKeys}
          isLoadingKeys={attributeKeysLoading}
          valueSuggestions={valueSuggestions}
          loadingValueKeys={loadingValueKeys}
          addButtonSuffix="Filter"
          keyPlaceholder="attribute (e.g. deployment.environment)"
          valuePlaceholder="value"
          enableOperators={true}
          joinsRowsOnOneKey={true}
          onKeySelected={(attributeKey: string): void => {
            void loadAttributeValues(attributeKey);
          }}
          onValueSearch={(attributeKey: string, searchText: string): void => {
            const existingTimeout: ReturnType<typeof setTimeout> | undefined =
              valueSearchTimeoutsRef.current[attributeKey];
            if (existingTimeout) {
              clearTimeout(existingTimeout);
            }

            valueSearchTimeoutsRef.current[attributeKey] = setTimeout(() => {
              void loadAttributeValues(attributeKey, searchText);
            }, 300);
          }}
          onChange={writeAttributeFilters}
        />
      </div>
    </CollapsibleSection>
  );
};

export default LogChartQueryEditor;
