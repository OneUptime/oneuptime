import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import DataSourceQueryConfig from "Common/Types/DataSource/DataSourceQueryConfig";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import {
  PROJECT_METRICS_DATA_SOURCE_ID,
  ProjectMetricsDataSourceUtil,
} from "Common/Types/DataSource/ProjectMetricsDataSource";
import DataSourceModel from "Common/Models/DatabaseModels/DataSource";
import DataSourceType, {
  DataSourceTypeProps,
  DataSourceTypeUtil,
} from "Common/Types/DataSource/DataSourceType";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import API from "Common/UI/Utils/API/API";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import CollapsibleSection from "Common/UI/Components/CollapsibleSection/CollapsibleSection";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import Input from "Common/UI/Components/Input/Input";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { getUnnamedText } from "../Components/DashboardWidgetFallbackWords";
import EmptyPromQLReasons from "../../Metrics/PromQL/EmptyPromQLReasons";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import {
  PROMQL_FUNCTION_SNIPPETS,
  PromQLSnippet,
  PromQLValidationIssue,
  filterMetricSuggestions,
  insertTokenIntoQuery,
  toPromQLLabelName,
  validatePromQLSyntax,
} from "../Utils/PromQLQueryHelper";
import { EmptyWidgetQuery } from "../Utils/UseWhyWidgetIsEmpty";

// Each query card's header: its label, and its Remove at the other end.
export const DATA_SOURCE_QUERY_CARD_HEADER_TEST_ID: string =
  "data-source-query-card-header";

/*
 * The source every project has (issue #7713): PromQL over its own metrics,
 * first in the picker, and what a new query reads until another is picked.
 */
export const PROJECT_METRICS_SOURCE_LABEL: string = translationKey(
  "This project's metrics (PromQL)",
);

export interface ComponentProps {
  component: DashboardBaseComponent;
  onChange: (component: DashboardBaseComponent) => void;
  variables?: Array<DashboardVariable> | undefined;
  metricTypes?: Array<MetricType> | undefined;
  telemetryAttributes?: Array<string> | undefined;
  // Those of its queries that came back empty, as the live preview ran them.
  emptyQueries?: ReadonlyArray<EmptyWidgetQuery> | undefined;
}

/*
 * Query editor for the four external Data Source widgets. Writes straight
 * through onChange/commitComponent (NOT through a BasicForm) so section-form
 * snapshot re-emits can't clobber it — the same contract the
 * TableColumnsEditor uses.
 *
 * The Data Source Chart holds an ARRAY of queries (arguments.queries) so
 * several series can be overlaid; Value/Gauge/Table hold a single query
 * (arguments.query). These widget types exist only to read external data,
 * so the query is the primary configuration, not an alternative mode of
 * some other widget.
 */
const DataSourceQueryEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const fieldsId: string = useId();
  const [dataSources, setDataSources] = useState<Array<DataSourceModel>>([]);
  const [loadError, setLoadError] = useState<string>("");
  const [metricSearchByCard, setMetricSearchByCard] = useState<
    Record<string, string>
  >({});

  const availableMetricNames: Array<string> = useMemo(() => {
    return (props.metricTypes || [])
      .map((metricType: MetricType): string => {
        return metricType.name || "";
      })
      .filter(Boolean);
  }, [props.metricTypes]);

  const availablePromQLLabels: Array<string> = useMemo(() => {
    const unique: Set<string> = new Set<string>();
    for (const attr of props.telemetryAttributes || []) {
      const normalized: string = toPromQLLabelName(attr);
      if (normalized) {
        unique.add(normalized);
      }
      if (unique.size >= 12) {
        break;
      }
    }
    return Array.from(unique);
  }, [props.telemetryAttributes]);

  useEffect(() => {
    let isMounted: boolean = true;

    const loadDataSources: () => Promise<void> = async (): Promise<void> => {
      try {
        const result: ListResult<DataSourceModel> =
          await ModelAPI.getList<DataSourceModel>({
            modelType: DataSourceModel,
            query: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            select: {
              _id: true,
              name: true,
              dataSourceType: true,
            },
            sort: {
              name: SortOrder.Ascending,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
          });
        if (isMounted) {
          setDataSources(result.data);
          setLoadError("");
        }
      } catch (err: unknown) {
        if (isMounted) {
          setLoadError(API.getFriendlyErrorMessage(err as Error));
        }
      }
    };

    loadDataSources().catch(() => {
      // surfaced via loadError state.
    });

    return () => {
      isMounted = false;
    };
  }, []);

  // Only the chart widget overlays several queries on one visualization.
  const isChart: boolean =
    props.component.componentType === DashboardComponentType.DataSourceChart;
  // Tables consume ROWS, not time series — the copy and fields differ.
  const isTable: boolean =
    props.component.componentType === DashboardComponentType.DataSourceTable;

  const componentArguments: Record<string, unknown> = (props.component
    .arguments || {}) as Record<string, unknown>;

  const queryConfigs: Array<DataSourceQueryConfig> = useMemo(() => {
    if (isChart) {
      return (
        (componentArguments["queries"] as Array<DataSourceQueryConfig>) || []
      );
    }
    const single: DataSourceQueryConfig | undefined = componentArguments[
      "query"
    ] as DataSourceQueryConfig | undefined;
    return single ? [single] : [];
  }, [componentArguments, isChart]);

  /*
   * A data source with no name, or no type, is named in the reader's
   * words (#7091); a name and a type it has are drawn as they are.
   */
  const dropdownOptions: Array<DropdownOption> = useMemo(() => {
    return [
      {
        value: PROJECT_METRICS_DATA_SOURCE_ID,
        label:
          translator.translateText(PROJECT_METRICS_SOURCE_LABEL) ||
          PROJECT_METRICS_SOURCE_LABEL,
      },
      ...dataSources.map((dataSource: DataSourceModel) => {
        return {
          value: dataSource._id?.toString() || "",
          label: `${dataSource.name || getUnnamedText(translator)} (${
            dataSource.dataSourceType || translator.translateText("Unknown")
          })`,
          isUserContent: true,
        };
      }),
    ];
  }, [dataSources, translator.language]);

  const writeConfigs: (next: Array<DataSourceQueryConfig>) => void = (
    next: Array<DataSourceQueryConfig>,
  ): void => {
    const nextArguments: Record<string, unknown> = {
      ...componentArguments,
    };

    if (isChart) {
      if (next.length > 0) {
        nextArguments["queries"] = next;
      } else {
        delete nextArguments["queries"];
      }
    } else if (next.length > 0 && next[0]) {
      nextArguments["query"] = next[0];
    } else {
      delete nextArguments["query"];
    }

    props.onChange({
      ...props.component,
      arguments: nextArguments,
    } as DashboardBaseComponent);
  };

  const getTypeOfDataSource: (
    dataSourceId: string,
  ) => DataSourceType | undefined = (
    dataSourceId: string,
  ): DataSourceType | undefined => {
    // The project's own metrics are read in PromQL, as a Prometheus is.
    if (ProjectMetricsDataSourceUtil.isProjectMetrics(dataSourceId)) {
      return DataSourceType.Prometheus;
    }

    const matched: DataSourceModel | undefined = dataSources.find(
      (dataSource: DataSourceModel) => {
        return dataSource._id?.toString() === dataSourceId;
      },
    );
    return matched?.dataSourceType;
  };

  const renderQueryCard: (
    config: DataSourceQueryConfig,
    index: number,
  ) => ReactElement = (
    config: DataSourceQueryConfig,
    index: number,
  ): ReactElement => {
    const selectedType: DataSourceType | undefined = getTypeOfDataSource(
      config.dataSourceId,
    );
    const typeProps: DataSourceTypeProps | undefined = selectedType
      ? DataSourceTypeUtil.getProps(selectedType)
      : undefined;
    // Nothing is said of a query that was changed since it was run.
    const emptyQuery: EmptyWidgetQuery | undefined =
      ProjectMetricsDataSourceUtil.isProjectMetrics(config.dataSourceId)
        ? props.emptyQueries?.find((empty: EmptyWidgetQuery): boolean => {
            return empty.writtenQuery === config.query;
          })
        : undefined;

    const updateConfig: (partial: Partial<DataSourceQueryConfig>) => void = (
      partial: Partial<DataSourceQueryConfig>,
    ): void => {
      const next: Array<DataSourceQueryConfig> = [...queryConfigs];
      next[index] = { ...config, ...partial };
      writeConfigs(next);
    };

    // Each field's own id: its label names it, and a click on that opens it.
    const fieldId: string = `${fieldsId}-${config.id || index}`;

    return (
      <div
        key={config.id || index}
        className="rounded-md border border-gray-200 p-3 mb-3 bg-gray-50/50"
        // A chart's queries have the same fields: "Query 2" says whose they are.
        {...(isChart
          ? { role: "group", "aria-labelledby": `${fieldId}-title` }
          : {})}
      >
        {/*
         * The card's label, and a small way to remove the query at its other
         * end, a gap apart at every width: on a phone the shared Button took
         * the header's whole width from the label on, and read as the card's
         * main action (issue #7331).
         */}
        <div
          className="flex items-center justify-between gap-3 mb-2"
          data-testid={DATA_SOURCE_QUERY_CARD_HEADER_TEST_ID}
        >
          <p
            id={`${fieldId}-title`}
            className="min-w-0 text-xs font-medium text-gray-600"
          >
            {isChart
              ? translator.translateTemplate("Query {{number}}", {
                  number: index + 1,
                })
              : translator.translateText("Query")}
          </p>
          <Button
            title="Remove"
            buttonStyle={ButtonStyleType.DANGER_OUTLINE}
            buttonSize={ButtonSize.Small}
            icon={IconProp.Trash}
            onClick={() => {
              const next: Array<DataSourceQueryConfig> = queryConfigs.filter(
                (_item: DataSourceQueryConfig, itemIndex: number) => {
                  return itemIndex !== index;
                },
              );
              writeConfigs(next);
            }}
          />
        </div>

        <label
          htmlFor={`${fieldId}-source`}
          className="block text-xs text-gray-500 mb-1"
        >
          {translator.translateText("Data Source")}
        </label>
        <Dropdown
          inputId={`${fieldId}-source`}
          value={dropdownOptions.find((option: DropdownOption) => {
            return option.value === config.dataSourceId;
          })}
          options={dropdownOptions}
          placeholder="Select a data source"
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            updateConfig({
              dataSourceId: value ? value.toString() : "",
            });
          }}
        />

        <label
          htmlFor={`${fieldId}-query`}
          className="block text-xs text-gray-500 mt-3 mb-1"
        >
          {typeProps
            ? translator.translateTemplate("Query ({{language}})", {
                language: typeProps.queryLanguageTitle,
              })
            : translator.translateText("Query")}
        </label>
        <TextArea
          id={`${fieldId}-query`}
          initialValue={config.query || ""}
          value={config.query || ""}
          placeholder={typeProps?.queryPlaceholder || "Enter your query"}
          disableSpellCheck={true}
          readsLeftToRight={true}
          className="block w-full resize-y rounded-md border border-gray-300 bg-white px-3 py-2 font-mono text-xs leading-5 text-gray-900 placeholder-gray-500 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500 min-h-24"
          onChange={(value: string) => {
            updateConfig({ query: value });
          }}
        />
        {emptyQuery && (
          <div className="mt-2">
            <EmptyPromQLReasons
              query={emptyQuery.ran}
              writtenQuery={config.query}
              isSmall={true}
              onQueryCorrected={(query: string) => {
                updateConfig({ query });
              }}
            />
          </div>
        )}
        {selectedType === DataSourceType.Prometheus &&
          (() => {
            const syntaxIssues: Array<PromQLValidationIssue> =
              validatePromQLSyntax(config.query || "", translator);
            const cardKey: string = config.id || String(index);
            const metricFilterText: string = metricSearchByCard[cardKey] || "";
            const suggestedMetrics: Array<string> = filterMetricSuggestions(
              availableMetricNames,
              metricFilterText,
              10,
            );

            return (
              <div className="mt-2 space-y-2">
                {syntaxIssues.length > 0 && (
                  <div
                    className="rounded-md border border-amber-200 bg-amber-50 px-2.5 py-2 space-y-1"
                    data-testid="promql-syntax-hints"
                  >
                    {syntaxIssues.map(
                      (issue: PromQLValidationIssue, issueIdx: number) => {
                        return (
                          <p
                            key={issueIdx}
                            className={`text-xs ${
                              issue.severity === "error"
                                ? "text-red-700 font-medium"
                                : "text-amber-800"
                            }`}
                          >
                            {issue.message}
                          </p>
                        );
                      },
                    )}
                  </div>
                )}

                {/* Quick PromQL snippets */}
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-xs text-gray-500">
                    {translator.translateText("Snippets:")}
                  </span>
                  {PROMQL_FUNCTION_SNIPPETS.map((snippet: PromQLSnippet) => {
                    return (
                      <button
                        key={snippet.syntax}
                        type="button"
                        data-testid={`promql-snippet-${snippet.syntax}`}
                        onClick={() => {
                          updateConfig({
                            query: insertTokenIntoQuery({
                              currentQuery: config.query || "",
                              token: snippet.template,
                            }),
                          });
                        }}
                        className="rounded-md border border-gray-200 bg-white px-2 py-0.5 font-mono text-xs text-gray-700 hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 transition-colors cursor-pointer"
                      >
                        {snippet.syntax}
                      </button>
                    );
                  })}
                </div>

                {/* Metric autocomplete suggestions when project metrics are loaded */}
                {availableMetricNames.length > 0 && (
                  <div
                    className="rounded-md border border-gray-200 bg-white p-2 space-y-1.5"
                    data-testid="promql-metric-suggestions"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span
                        id={`${fieldId}-insert-metric`}
                        className="text-xs font-medium text-gray-600"
                      >
                        {translator.translateText("Insert metric")}
                      </span>
                      <div className="w-48">
                        <Input
                          ariaLabelledby={`${fieldId}-insert-metric`}
                          value={metricFilterText}
                          placeholder="Filter metrics..."
                          isSearchOrFilter={true}
                          onChange={(value: string) => {
                            setMetricSearchByCard(
                              (prev: Record<string, string>) => {
                                return { ...prev, [cardKey]: value };
                              },
                            );
                          }}
                        />
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {suggestedMetrics.length > 0 ? (
                        suggestedMetrics.map((metricName: string) => {
                          return (
                            <button
                              key={metricName}
                              type="button"
                              data-testid={`promql-metric-chip-${metricName}`}
                              onClick={() => {
                                updateConfig({
                                  query: insertTokenIntoQuery({
                                    currentQuery: config.query || "",
                                    token: metricName,
                                  }),
                                });
                              }}
                              className="rounded-md border border-gray-200 bg-gray-50 px-2 py-0.5 font-mono text-xs text-gray-700 hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 transition-colors cursor-pointer"
                            >
                              {metricName}
                            </button>
                          );
                        })
                      ) : (
                        <span className="text-xs text-gray-500">
                          {translator.translateText("No matching metrics")}
                        </span>
                      )}
                    </div>
                  </div>
                )}

                {/* Label insertion suggestions when telemetry attributes are loaded */}
                {availablePromQLLabels.length > 0 && (
                  <div
                    className="flex flex-wrap items-center gap-1.5"
                    data-testid="promql-label-suggestions"
                  >
                    <span className="text-xs text-gray-500">
                      {translator.translateText("Labels:")}
                    </span>
                    {availablePromQLLabels.map((labelName: string) => {
                      return (
                        <button
                          key={labelName}
                          type="button"
                          data-testid={`promql-label-chip-${labelName}`}
                          onClick={() => {
                            updateConfig({
                              query: insertTokenIntoQuery({
                                currentQuery: config.query || "",
                                token: labelName,
                                mode: "label",
                              }),
                            });
                          }}
                          className="rounded-md border border-gray-200 bg-white px-2 py-0.5 font-mono text-xs text-gray-700 hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 transition-colors cursor-pointer"
                        >
                          {labelName}
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })()}

        {/* Insert dashboard variable chips for any data source query */}
        {props.variables && props.variables.length > 0 && (
          <div
            className="mt-2 flex flex-wrap items-center gap-1.5"
            data-testid="data-source-insert-variables"
          >
            <span className="text-xs text-gray-500">
              {translator.translateText("Insert variable:")}
            </span>
            {props.variables.map((variable: DashboardVariable) => {
              return (
                <button
                  key={variable.id}
                  type="button"
                  data-testid={`insert-variable-chip-${variable.name}`}
                  onClick={() => {
                    updateConfig({
                      query: insertTokenIntoQuery({
                        currentQuery: config.query || "",
                        token: `{{${variable.name}}}`,
                      }),
                    });
                  }}
                  className="rounded-md border border-indigo-200 bg-indigo-50/70 px-2 py-0.5 font-mono text-xs text-indigo-700 hover:bg-indigo-100 transition-colors cursor-pointer"
                >
                  {`{{${variable.name}}}`}
                </button>
              );
            })}
          </div>
        )}

        {selectedType && DataSourceTypeUtil.isDatabaseType(selectedType) && (
          <p className="mt-1 text-xs text-gray-500">
            {translator.translateText(
              isTable
                ? "Any read-only query works — rows render as-is."
                : "Return a time column (time/timestamp) and a numeric value column; extra columns become series labels.",
            )}{" "}
            {/* The macros and the variable syntax are code, the same in every language. */}
            <TranslatedSentence
              template="Time macros: {{macros}} (UTC). Dashboard variables: {{variableSyntax}}."
              slots={{
                macros: (
                  <code>
                    $__startTime, $__endTime, $__startTimeMs, $__endTimeMs,
                    $__rangeSeconds
                  </code>
                ),
                variableSyntax: <code>{"{{variableName}}"}</code>,
              }}
            />
          </p>
        )}
        {ProjectMetricsDataSourceUtil.isProjectMetrics(config.dataSourceId) && (
          <p className="mt-1 text-xs text-gray-500">
            {translator.translateText(
              "Runs over this project's metrics, as the PromQL tab on the Metrics page does, for the services you may read.",
            )}
          </p>
        )}
        {selectedType && !DataSourceTypeUtil.isDatabaseType(selectedType) && (
          <p className="mt-1 text-xs text-gray-500">
            <TranslatedSentence
              template="Dashboard variables interpolate with {{variableSyntax}}."
              slots={{
                variableSyntax: <code>{"{{variableName}}"}</code>,
              }}
            />
          </p>
        )}

        {!isTable && (
          <>
            <label
              htmlFor={`${fieldId}-legend`}
              className="block text-xs text-gray-500 mt-3 mb-1"
            >
              {translator.translateText("Legend (optional)")}
            </label>
            <Input
              id={`${fieldId}-legend`}
              value={config.legend || ""}
              placeholder="e.g. {{instance}} — errors"
              onChange={(value: string) => {
                updateConfig({ legend: value || undefined });
              }}
            />
          </>
        )}
      </div>
    );
  };

  return (
    <div className="mt-3">
      <CollapsibleSection
        title="Query"
        description={
          isTable
            ? "Rows to render: PromQL over this project's metrics, or a query to a connected system (Prometheus, SQL, ClickHouse, Loki, Elasticsearch, REST)."
            : "Data to visualize: PromQL over this project's metrics, or a query to a connected system (Prometheus, SQL, ClickHouse, Loki, Elasticsearch, REST)."
        }
        variant="bordered"
        /*
         * Never collapsed: on these widget types the query IS the widget,
         * so hiding it behind a disclosure would hide the only setting that
         * makes the widget show anything.
         */
        defaultCollapsed={false}
      >
        <div>
          {loadError && (
            <p className="text-xs text-red-700">
              <ErrorInSentence message={loadError} showWhereToLook={true} />
            </p>
          )}
          {!loadError && dataSources.length === 0 && (
            <p className="mb-3 text-xs text-gray-500">
              {translator.translateText(
                "No outside data sources connected yet: this project's metrics are here to query with PromQL. To chart another system, add it under Dashboards → Settings → Data Sources.",
              )}
            </p>
          )}
          {queryConfigs.map(
            (config: DataSourceQueryConfig, index: number): ReactElement => {
              return renderQueryCard(config, index);
            },
          )}
          {/*
           * Always: the project's own metrics are a source every project
           * has, so a new query starts on them.
           */}
          {(isChart || queryConfigs.length === 0) && (
            <Button
              title="Add Query"
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              icon={IconProp.Add}
              onClick={() => {
                writeConfigs([
                  ...queryConfigs,
                  {
                    id: ObjectID.generate().toString(),
                    dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
                    query: "",
                  },
                ]);
              }}
            />
          )}
        </div>
      </CollapsibleSection>
    </div>
  );
};

export default DataSourceQueryEditor;
