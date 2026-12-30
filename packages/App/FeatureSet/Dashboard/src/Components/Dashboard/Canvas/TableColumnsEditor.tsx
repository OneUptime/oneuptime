import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import {
  TableColumn,
  TableColumnKind,
  TableColumnThresholds,
  TableThresholdStyle,
} from "Common/Types/Dashboard/DashboardComponents/DashboardTableComponent";
import {
  TableColumnDisplay,
  getTableColumnDisplay,
} from "Common/Utils/Dashboard/TableThresholds";
import { DashboardValueMappings } from "Common/Types/Dashboard/DashboardValueMapping";
import TableColumnThresholdsEditor from "./TableColumnThresholdsEditor";
import TableColumnValueMappingsEditor from "./TableColumnValueMappingsEditor";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import findMetricType from "Common/Utils/Metrics/FindMetricType";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import IconProp from "Common/Types/Icon/IconProp";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import MetricTypeSearch, {
  MetricTypeSearchState,
  useMetricTypeSearch,
  useMetricTypesHeldIn,
} from "../../Metrics/Utils/MetricTypeSearch";

// Each column card's header: its letter and kind, and its Remove.
export const TABLE_COLUMN_CARD_HEADER_TEST_ID: string =
  "table-column-card-header";

// A metric column's Metric picker, by the column's id.
export const getTableColumnMetricPickerTestId: (columnId: string) => string = (
  columnId: string,
): string => {
  return `table-column-metric-picker-${columnId}`;
};

// The row under the cards: Add Metric and Add Formula.
export const TABLE_COLUMNS_ADD_ROW_TEST_ID: string = "table-columns-add-row";

export interface ComponentProps {
  columns: Array<TableColumn>;
  metricTypes: Array<MetricType>;
  onChange: (columns: Array<TableColumn>) => void;
  /*
   * How the table colors a value past a threshold, so each column's
   * thresholds show their levels as the table will draw them.
   */
  thresholdStyle?: TableThresholdStyle | undefined;
}

/*
 * How a column shows its values (TableThresholds.getTableColumnDisplay):
 * what its thresholds are typed in, and the unit written after them.
 */
export const getTableColumnEditorDisplay: (data: {
  column: TableColumn;
  metricTypes: Array<MetricType>;
}) => TableColumnDisplay = (data: {
  column: TableColumn;
  metricTypes: Array<MetricType>;
}): TableColumnDisplay => {
  if (data.column.kind !== TableColumnKind.Metric) {
    return getTableColumnDisplay({ columnUnit: data.column.unit });
  }

  const metricType: MetricType | undefined = findMetricType(
    data.metricTypes,
    data.column.metricName,
  );

  return getTableColumnDisplay({
    columnUnit: data.column.unit,
    metricUnit: metricType?.unit || undefined,
    metricName: data.column.metricName,
  });
};

/*
 * A metric column's picker's options (#10764): the metrics the board read -
 * the project's first 10,000 by name, and the ones its widgets chart - then
 * what the picker's search found on the server past them, then the metric
 * the column holds. That one is named even when no list has it (a name the
 * project sends no metric of any more), so a saved column never shows as no
 * metric. Each name once.
 */
export const getTableColumnMetricOptions: (data: {
  metricTypes: Array<MetricType>;
  found: Array<MetricType>;
  metricName: string | undefined;
}) => Array<DropdownOption> = (data: {
  metricTypes: Array<MetricType>;
  found: Array<MetricType>;
  metricName: string | undefined;
}): Array<DropdownOption> => {
  const names: Set<string> = new Set<string>();

  for (const metricType of [...data.metricTypes, ...data.found]) {
    if (metricType.name) {
      names.add(metricType.name);
    }
  }

  if (data.metricName) {
    names.add(data.metricName);
  }

  return DropdownUtil.getDropdownOptionsFromArray(Array.from(names));
};

interface TableColumnMetricPickerProps {
  columnId: string;
  // The box typed into, named by the column's Metric label.
  inputId: string;
  metricName: string | undefined;
  metricTypes: Array<MetricType>;
  /*
   * The metric picked, and what is known of it when the picker's search
   * found it: its unit, for the column's thresholds.
   */
  onPick: (
    metricName: string | undefined,
    metricType: MetricType | undefined,
  ) => void;
}

/*
 * A metric column's Metric: the board's metrics, and the project's others
 * searched on the server as the person types (#10764). The picker offered
 * the board's first 10,000 metric types only, so a metric past them could
 * be charted - the query picker searches - but not picked as a column.
 * Each column searches on its own, so typing in one leaves the others be.
 */
const TableColumnMetricPicker: FunctionComponent<
  TableColumnMetricPickerProps
> = (props: TableColumnMetricPickerProps): ReactElement => {
  const metricSearch: MetricTypeSearchState = useMetricTypeSearch();

  const options: Array<DropdownOption> = useMemo((): Array<DropdownOption> => {
    return getTableColumnMetricOptions({
      metricTypes: props.metricTypes,
      found: metricSearch.found,
      metricName: props.metricName,
    });
  }, [props.metricTypes, metricSearch.found, props.metricName]);

  const selected: DropdownOption | undefined = props.metricName
    ? options.find((option: DropdownOption): boolean => {
        return String(option.value) === props.metricName;
      })
    : undefined;

  return (
    <div data-testid={getTableColumnMetricPickerTestId(props.columnId)}>
      <Dropdown
        options={options}
        value={selected}
        placeholder="Pick a metric"
        inputId={props.inputId}
        onSearchTextChange={metricSearch.onSearchTextChange}
        onChange={(
          value: DropdownValue | Array<DropdownValue> | null,
        ): void => {
          const metricName: string | undefined = value
            ? String(value)
            : undefined;

          props.onPick(
            metricName,
            metricName
              ? metricSearch.found.find((metricType: MetricType): boolean => {
                  return metricType.name === metricName;
                })
              : undefined,
          );
        }}
      />
    </div>
  );
};

const TableColumnsEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const columns: Array<TableColumn> = props.columns || [];

  /*
   * The metrics the board's list does not have that its columns hold
   * (#10764): picked from a column's search, kept as they are picked, or
   * read by their names - the board reads the metrics its widgets chart
   * too, but a moment later, and only on the board. Their units are the
   * columns' when none is typed.
   */
  const [readMetricTypes, setReadMetricTypes] = useState<Array<MetricType>>([]);
  const knownMetricTypes: Array<MetricType> = useMemo((): Array<MetricType> => {
    return readMetricTypes.length > 0
      ? [...props.metricTypes, ...readMetricTypes]
      : props.metricTypes;
  }, [props.metricTypes, readMetricTypes]);

  const keepReadMetricTypes: (read: Array<MetricType>) => void = (
    read: Array<MetricType>,
  ): void => {
    setReadMetricTypes((current: Array<MetricType>): Array<MetricType> => {
      return MetricTypeSearch.merge(current, read);
    });
  };

  useMetricTypesHeldIn({
    holder: columns,
    known: knownMetricTypes,
    onRead: keepReadMetricTypes,
  });

  const aggregationOptions: Array<DropdownOption> =
    DropdownUtil.getDropdownOptionsFromEnum(MetricsAggregationType);

  const usedVariables: Set<string> = new Set(
    columns.map((c: TableColumn): string => {
      return c.variable;
    }),
  );

  const nextVariableLetter: () => string = (): string => {
    for (let i: number = 0; i < 26; i++) {
      const candidate: string = String.fromCharCode(97 + i);
      if (!usedVariables.has(candidate)) {
        return candidate;
      }
    }
    return `v${columns.length + 1}`;
  };

  const updateColumn: (index: number, patch: Partial<TableColumn>) => void = (
    index: number,
    patch: Partial<TableColumn>,
  ): void => {
    const next: Array<TableColumn> = [...columns];
    next[index] = { ...next[index]!, ...patch };
    props.onChange(next);
  };

  /*
   * Thresholds are replaced, not merged: turning them off takes the key
   * off the column, so a column that never had them stores nothing.
   */
  const writeThresholds: (
    index: number,
    thresholds: TableColumnThresholds | undefined,
  ) => void = (
    index: number,
    thresholds: TableColumnThresholds | undefined,
  ): void => {
    const next: Array<TableColumn> = [...columns];
    const column: TableColumn = { ...next[index]! };

    if (thresholds) {
      column.thresholds = thresholds;
    } else {
      delete column.thresholds;
    }

    next[index] = column;
    props.onChange(next);
  };

  // The same for its value mappings: none left, no key.
  const writeValueMappings: (
    index: number,
    valueMappings: DashboardValueMappings | undefined,
  ) => void = (
    index: number,
    valueMappings: DashboardValueMappings | undefined,
  ): void => {
    const next: Array<TableColumn> = [...columns];
    const column: TableColumn = { ...next[index]! };

    if (valueMappings) {
      column.valueMappings = valueMappings;
    } else {
      delete column.valueMappings;
    }

    next[index] = column;
    props.onChange(next);
  };

  const removeColumn: (index: number) => void = (index: number): void => {
    const next: Array<TableColumn> = [...columns];
    next.splice(index, 1);
    props.onChange(next);
  };

  const addColumn: (kind: TableColumnKind) => void = (
    kind: TableColumnKind,
  ): void => {
    const variable: string = nextVariableLetter();
    const newColumn: TableColumn =
      kind === TableColumnKind.Metric
        ? {
            id: ObjectID.generate().toString(),
            variable,
            header: `Column ${columns.length + 1}`,
            kind: TableColumnKind.Metric,
            showAsColumn: true,
            metricName: undefined,
            aggregation: MetricsAggregationType.Avg,
            decimals: 2,
          }
        : {
            id: ObjectID.generate().toString(),
            variable,
            header: `Formula ${columns.length + 1}`,
            kind: TableColumnKind.Formula,
            showAsColumn: true,
            formula: "",
            decimals: 2,
          };
    props.onChange([...columns, newColumn]);
  };

  const referenceVariables: string = columns
    .map((c: TableColumn): string => {
      return c.variable;
    })
    .filter((v: string): boolean => {
      return Boolean(v);
    })
    .join(", ");

  return (
    <div className="mt-2 space-y-3">
      {columns.length === 0 && (
        <div className="text-xs text-gray-500 italic px-3 py-4 border border-dashed border-gray-200 rounded-lg text-center">
          {translator.translateText(
            "No metrics or formulas yet. Add one below to get started.",
          )}
        </div>
      )}

      {columns.map((column: TableColumn, index: number): ReactElement => {
        const isMetric: boolean = column.kind === TableColumnKind.Metric;
        const isFormula: boolean = column.kind === TableColumnKind.Formula;
        const showAsColumn: boolean = column.showAsColumn !== false;

        const selectedAggregation: DropdownOption | undefined =
          column.aggregation
            ? aggregationOptions.find((o: DropdownOption): boolean => {
                return String(o.value) === column.aggregation;
              })
            : undefined;

        // How the column's cells read: what is typed about them is in this scale.
        const display: TableColumnDisplay = getTableColumnEditorDisplay({
          column,
          metricTypes: knownMetricTypes,
        });

        const cardClasses: string = showAsColumn
          ? "p-3 border border-gray-200 rounded-lg bg-gray-50"
          : "p-3 border border-dashed border-gray-300 rounded-lg bg-gray-50/60";

        return (
          <div key={column.id} className={cardClasses}>
            <div
              className="flex items-center justify-between gap-3 mb-3"
              data-testid={TABLE_COLUMN_CARD_HEADER_TEST_ID}
            >
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <span className="inline-flex items-center justify-center h-5 px-1.5 rounded bg-indigo-100 text-indigo-700 text-xs font-semibold">
                  {column.variable}
                </span>
                <span className="text-xs font-medium text-gray-500 uppercase tracking-wide">
                  {translator.translateText(isMetric ? "Metric" : "Formula")}
                </span>
                {!showAsColumn && (
                  <span className="text-xs text-gray-500 italic">
                    {translator.translateText(
                      "(hidden — used by formulas only)",
                    )}
                  </span>
                )}
              </div>
              {/*
               * Its own size beside the column's name, at every width
               * (issue #7331): the shared Button has no width of its own.
               */}
              <div className="flex-none">
                <Button
                  title="Remove"
                  buttonSize={ButtonSize.Small}
                  buttonStyle={ButtonStyleType.DANGER_OUTLINE}
                  icon={IconProp.Trash}
                  onClick={(): void => {
                    removeColumn(index);
                  }}
                />
              </div>
            </div>

            <label className="flex items-center gap-2 mb-3 text-xs text-gray-700 select-none cursor-pointer">
              <input
                type="checkbox"
                checked={showAsColumn}
                onChange={(e: React.ChangeEvent<HTMLInputElement>): void => {
                  updateColumn(index, { showAsColumn: e.target.checked });
                }}
                className="h-3.5 w-3.5 rounded border-gray-300 text-indigo-600 accent-indigo-600 focus:ring-indigo-500"
              />
              {translator.translateText("Show as column in the table")}
            </label>

            <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
              {showAsColumn && (
                <div>
                  <label
                    className="block text-xs font-medium text-gray-600 mb-1"
                    htmlFor={`table-column-header-${column.id}`}
                  >
                    {translator.translateText("Column header")}
                  </label>
                  <Input
                    id={`table-column-header-${column.id}`}
                    type={InputType.TEXT}
                    value={column.header}
                    placeholder="Column header"
                    onChange={(value: string): void => {
                      updateColumn(index, { header: value });
                    }}
                  />
                </div>
              )}

              {isMetric && (
                <div>
                  <label
                    className="block text-xs font-medium text-gray-600 mb-1"
                    htmlFor={`table-column-metric-${column.id}`}
                  >
                    {translator.translateText("Metric")}
                  </label>
                  <TableColumnMetricPicker
                    columnId={column.id}
                    inputId={`table-column-metric-${column.id}`}
                    metricName={column.metricName}
                    metricTypes={knownMetricTypes}
                    onPick={(
                      metricName: string | undefined,
                      metricType: MetricType | undefined,
                    ): void => {
                      if (metricType) {
                        keepReadMetricTypes([metricType]);
                      }

                      updateColumn(index, { metricName });
                    }}
                  />
                </div>
              )}

              {isMetric && (
                <div>
                  <label
                    className="block text-xs font-medium text-gray-600 mb-1"
                    htmlFor={`table-column-aggregation-${column.id}`}
                  >
                    {translator.translateText("Aggregation")}
                  </label>
                  <Dropdown
                    inputId={`table-column-aggregation-${column.id}`}
                    options={aggregationOptions}
                    value={selectedAggregation}
                    placeholder="Avg"
                    onChange={(
                      value: DropdownValue | Array<DropdownValue> | null,
                    ): void => {
                      updateColumn(index, {
                        aggregation: value
                          ? (String(value) as MetricsAggregationType)
                          : undefined,
                      });
                    }}
                  />
                </div>
              )}

              {isFormula && (
                <div className="md:col-span-1">
                  <label
                    className="block text-xs font-medium text-gray-600 mb-1"
                    htmlFor={`table-column-formula-${column.id}`}
                  >
                    {translator.translateText("Formula")}
                  </label>
                  <Input
                    id={`table-column-formula-${column.id}`}
                    type={InputType.TEXT}
                    value={column.formula || ""}
                    placeholder="(a / b) * 100"
                    onChange={(value: string): void => {
                      updateColumn(index, { formula: value });
                    }}
                  />
                  <p className="mt-1 text-xs text-gray-500">
                    {referenceVariables
                      ? translator.translateTemplate(
                          "Available variables: {{variables}}",
                          { variables: referenceVariables },
                        )
                      : translator.translateText(
                          "Add a metric first so its variable can be referenced here.",
                        )}
                  </p>
                </div>
              )}

              {showAsColumn && (
                <div>
                  <label
                    className="block text-xs font-medium text-gray-600 mb-1"
                    htmlFor={`table-column-decimals-${column.id}`}
                  >
                    {translator.translateText("Decimals")}
                  </label>
                  <Input
                    id={`table-column-decimals-${column.id}`}
                    type={InputType.NUMBER}
                    value={
                      typeof column.decimals === "number"
                        ? String(column.decimals)
                        : ""
                    }
                    placeholder="2"
                    onChange={(value: string): void => {
                      const parsed: number = parseInt(value, 10);
                      updateColumn(index, {
                        decimals: Number.isFinite(parsed) ? parsed : undefined,
                      });
                    }}
                  />
                </div>
              )}

              {showAsColumn && (
                <div>
                  <label
                    className="block text-xs font-medium text-gray-600 mb-1"
                    htmlFor={`table-column-unit-${column.id}`}
                  >
                    {translator.translateText("Unit")}
                  </label>
                  <Input
                    id={`table-column-unit-${column.id}`}
                    type={InputType.TEXT}
                    value={column.unit || ""}
                    placeholder={
                      isMetric ? "Auto (uses metric unit)" : "e.g. %, ms, GB"
                    }
                    onChange={(value: string): void => {
                      updateColumn(index, { unit: value || undefined });
                    }}
                  />
                  {isMetric && (
                    <p className="mt-1 text-xs text-gray-500">
                      {translator.translateText(
                        "Leave blank to inherit the metric's native unit.",
                      )}
                    </p>
                  )}
                </div>
              )}
            </div>

            {showAsColumn && (
              <>
                <TableColumnThresholdsEditor
                  columnId={column.id}
                  thresholds={column.thresholds}
                  display={display}
                  thresholdStyle={
                    props.thresholdStyle || TableThresholdStyle.Text
                  }
                  onChange={(
                    thresholds: TableColumnThresholds | undefined,
                  ): void => {
                    writeThresholds(index, thresholds);
                  }}
                />
                <TableColumnValueMappingsEditor
                  columnId={column.id}
                  valueMappings={column.valueMappings}
                  unit={display.unit}
                  onChange={(
                    valueMappings: DashboardValueMappings | undefined,
                  ): void => {
                    writeValueMappings(index, valueMappings);
                  }}
                />
              </>
            )}
          </div>
        );
      })}

      {/*
       * Two small buttons side by side, each its own size at every width:
       * on a phone the shared Button took half the row each, in larger
       * words that broke over two lines in German (issue #7331's footer
       * look, as the cards' Remove had). They wrap under each other when
       * they do not fit.
       */}
      <div
        className="flex flex-wrap gap-2 pt-1"
        data-testid={TABLE_COLUMNS_ADD_ROW_TEST_ID}
      >
        <Button
          title="Add Metric"
          buttonSize={ButtonSize.Small}
          buttonStyle={ButtonStyleType.OUTLINE}
          icon={IconProp.Add}
          onClick={(): void => {
            addColumn(TableColumnKind.Metric);
          }}
        />
        <Button
          title="Add Formula"
          buttonSize={ButtonSize.Small}
          buttonStyle={ButtonStyleType.OUTLINE}
          icon={IconProp.Add}
          onClick={(): void => {
            addColumn(TableColumnKind.Formula);
          }}
        />
      </div>
    </div>
  );
};

export default TableColumnsEditor;
