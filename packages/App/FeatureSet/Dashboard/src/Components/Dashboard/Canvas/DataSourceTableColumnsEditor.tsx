import React, {
  FunctionComponent,
  ReactElement,
  useId,
  useMemo,
  useState,
} from "react";
import { DataSourceTableColumnSetting } from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceTableComponent";
import {
  TableColumnThresholds,
  TableThresholdStyle,
} from "Common/Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardValueMappings } from "Common/Types/Dashboard/DashboardValueMapping";
import DataSourceTableResult from "Common/Types/DataSource/DataSourceTableResult";
import IconProp from "Common/Types/Icon/IconProp";
import {
  DataSourceTableColumnEntry,
  getDataSourceTableColumnSettings,
  isDateColumn,
  isNumberColumn,
  listDataSourceTableColumns,
  readStoredDataSourceTableColumns,
} from "Common/Utils/Dashboard/DataSourceTableColumns";
import { readTableThresholdNumber } from "Common/Utils/Dashboard/TableThresholds";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CheckboxElement from "Common/UI/Components/Checkbox/Checkbox";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import DraggableRows, { moveRow } from "./DraggableRows";
import SettingNumberInput from "./SettingNumberInput";
import TableColumnThresholdsEditor from "./TableColumnThresholdsEditor";
import TableColumnValueMappingsEditor from "./TableColumnValueMappingsEditor";

export interface ComponentProps {
  // The widget's `columns` as stored; absent on one saved without them.
  value: unknown;
  // What its query returned last, as its live preview reports it.
  result: DataSourceTableResult | null | undefined;
  // How the table colors a value past a threshold, for the legends' look.
  thresholdStyle: TableThresholdStyle;
  onChange: (columns: Array<DataSourceTableColumnSetting>) => void;
}

export const DATA_SOURCE_TABLE_COLUMNS_TEST_ID: string =
  "data-source-table-columns";
export const DATA_SOURCE_TABLE_COLUMN_ROW_TEST_ID: string =
  "data-source-table-column";

const LABEL_CLASS_NAME: string = "block text-xs font-medium text-gray-600 mb-1";

/*
 * A Data Source table's columns (issue #22006): the ones its query returns,
 * in the table's order. Each is a line - a grip to move it, a box to show or
 * hide it, and its name, which opens what there is to say about it: its
 * header, and for numbers the unit, the decimals and the thresholds a metric
 * table's column has, and the words its values show as.
 *
 * One the query no longer returns keeps its settings, in case it does again,
 * and says so with a way to take it off the list. While the query returns no
 * rows at all nothing is said: a table without rows has no labels to name.
 */
const DataSourceTableColumnsEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const listId: string = useId();
  const [openKeys, setOpenKeys] = useState<ReadonlyArray<string>>([]);

  const entries: Array<DataSourceTableColumnEntry> = useMemo(() => {
    return listDataSourceTableColumns({
      returned: props.result?.columns || [],
      settings: readStoredDataSourceTableColumns(props.value),
    });
  }, [props.result, props.value]);

  const hasRows: boolean = (props.result?.rows || []).length > 0;

  const isGone: (entry: DataSourceTableColumnEntry) => boolean = (
    entry: DataSourceTableColumnEntry,
  ): boolean => {
    return hasRows && entry.column === null;
  };

  const shownCount: number = entries.filter(
    (entry: DataSourceTableColumnEntry): boolean => {
      return entry.isShown && !isGone(entry);
    },
  ).length;

  const write: (next: Array<DataSourceTableColumnEntry>) => void = (
    next: Array<DataSourceTableColumnEntry>,
  ): void => {
    props.onChange(getDataSourceTableColumnSettings(next));
  };

  const writeEntry: (
    key: string,
    change: Partial<DataSourceTableColumnEntry>,
  ) => void = (
    key: string,
    change: Partial<DataSourceTableColumnEntry>,
  ): void => {
    write(
      entries.map(
        (entry: DataSourceTableColumnEntry): DataSourceTableColumnEntry => {
          return entry.setting.key === key ? { ...entry, ...change } : entry;
        },
      ),
    );
  };

  // One setting of a column, taken off it when it is cleared.
  const writeSetting: <K extends keyof DataSourceTableColumnSetting>(
    entry: DataSourceTableColumnEntry,
    name: K,
    value: DataSourceTableColumnSetting[K] | undefined,
  ) => void = <K extends keyof DataSourceTableColumnSetting>(
    entry: DataSourceTableColumnEntry,
    name: K,
    value: DataSourceTableColumnSetting[K] | undefined,
  ): void => {
    const setting: DataSourceTableColumnSetting = { ...entry.setting };

    if (value === undefined || value === "") {
      delete setting[name];
    } else {
      setting[name] = value;
    }

    writeEntry(entry.setting.key, { setting });
  };

  // What there is to say about a column, under its line.
  const renderSettings: (
    entry: DataSourceTableColumnEntry,
    index: number,
  ) => ReactElement = (
    entry: DataSourceTableColumnEntry,
    index: number,
  ): ReactElement => {
    const { column, setting }: DataSourceTableColumnEntry = entry;
    const fieldId: string = `${listId}-${index}`;
    /*
     * A column not in the result says what it holds by what was said about
     * it: only numbers have a unit, decimals or thresholds.
     */
    const isNumber: boolean = column
      ? isNumberColumn(column)
      : Boolean(
          setting.unit || setting.thresholds || setting.decimals !== undefined,
        );
    const isDate: boolean = Boolean(column && isDateColumn(column));

    return (
      <div className="border-t border-gray-100 bg-gray-50 px-3 py-3">
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          <div className={isNumber ? "md:col-span-2" : ""}>
            <label htmlFor={`${fieldId}-header`} className={LABEL_CLASS_NAME}>
              {translator.translateText("Column header")}
            </label>
            <Input
              id={`${fieldId}-header`}
              type={InputType.TEXT}
              value={setting.header || ""}
              // The query's own name for it, as written.
              placeholder={column?.title || setting.key}
              isPlaceholderTranslated={true}
              dataTestId={`data-source-table-column-header-${index}`}
              onChange={(value: string): void => {
                writeSetting(entry, "header", value);
              }}
            />
          </div>
          {isNumber ? (
            <>
              <div>
                <label
                  htmlFor={`${fieldId}-decimals`}
                  className={LABEL_CLASS_NAME}
                >
                  {translator.translateText("Decimals")}
                </label>
                <SettingNumberInput
                  id={`${fieldId}-decimals`}
                  value={readTableThresholdNumber(setting.decimals)}
                  placeholder="Auto"
                  dataTestId={`data-source-table-column-decimals-${index}`}
                  onChange={(value: number | undefined): void => {
                    writeSetting(entry, "decimals", value);
                  }}
                />
              </div>
              <div>
                <label htmlFor={`${fieldId}-unit`} className={LABEL_CLASS_NAME}>
                  {translator.translateText("Unit")}
                </label>
                <Input
                  id={`${fieldId}-unit`}
                  type={InputType.TEXT}
                  value={setting.unit || ""}
                  placeholder="e.g. %, ms, GB"
                  dataTestId={`data-source-table-column-unit-${index}`}
                  onChange={(value: string): void => {
                    writeSetting(entry, "unit", value);
                  }}
                />
              </div>
            </>
          ) : (
            <></>
          )}
        </div>
        {isNumber ? (
          <TableColumnThresholdsEditor
            columnId={String(index)}
            thresholds={setting.thresholds}
            display={{ unit: setting.unit?.trim() || undefined, factor: 1 }}
            thresholdStyle={props.thresholdStyle}
            onChange={(thresholds: TableColumnThresholds | undefined): void => {
              writeSetting(entry, "thresholds", thresholds);
            }}
          />
        ) : (
          <></>
        )}
        {isDate ? (
          <></>
        ) : (
          <TableColumnValueMappingsEditor
            columnId={String(index)}
            valueMappings={setting.valueMappings}
            unit={isNumber ? setting.unit?.trim() || undefined : undefined}
            isTextValue={!isNumber}
            onChange={(
              valueMappings: DashboardValueMappings | undefined,
            ): void => {
              writeSetting(entry, "valueMappings", valueMappings);
            }}
          />
        )}
      </div>
    );
  };

  const renderRow: (
    entry: DataSourceTableColumnEntry,
    index: number,
    grip: ReactElement | null,
  ) => ReactElement = (
    entry: DataSourceTableColumnEntry,
    index: number,
    grip: ReactElement | null,
  ): ReactElement => {
    const key: string = entry.setting.key;
    const isOpen: boolean = openKeys.includes(key);
    const isNotReturned: boolean = isGone(entry);
    const isLastShown: boolean =
      entry.isShown && !isNotReturned && shownCount <= 1;
    const settingsId: string = `${listId}-${index}-settings`;

    return (
      <div data-testid={DATA_SOURCE_TABLE_COLUMN_ROW_TEST_ID} data-column={key}>
        <div className="flex items-center gap-1.5 px-2">
          {grip}
          <div className="flex-none">
            <CheckboxElement
              value={entry.isShown}
              disabled={isLastShown}
              ariaLabel={translator.translateTemplate("Show {{value}}", {
                value: entry.title,
              })}
              isAriaLabelTranslated={true}
              // In English: the checkbox draws it in the reader's language.
              hoverText={
                isLastShown
                  ? translationKey("A table shows at least one column.")
                  : undefined
              }
              dataTestId={`data-source-table-column-shown-${index}`}
              onChange={(isShown: boolean): void => {
                writeEntry(key, { isShown });
              }}
            />
          </div>
          <button
            type="button"
            aria-expanded={isOpen}
            aria-controls={isOpen ? settingsId : undefined}
            data-testid={`data-source-table-column-open-${index}`}
            className="flex min-h-11 min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-md text-start focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            onClick={(): void => {
              setOpenKeys(
                (keys: ReadonlyArray<string>): ReadonlyArray<string> => {
                  return isOpen
                    ? keys.filter((openKey: string): boolean => {
                        return openKey !== key;
                      })
                    : [...keys, key];
                },
              );
            }}
          >
            <span className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
              <span
                className={`max-w-full truncate text-sm ${
                  entry.isShown
                    ? "font-medium text-gray-900"
                    : "font-normal text-gray-500"
                }`}
              >
                {entry.title}
              </span>
              {entry.title !== key ? (
                <span className="max-w-full truncate font-mono text-xs text-gray-500">
                  {key}
                </span>
              ) : (
                <></>
              )}
              {isNotReturned ? (
                <span
                  className="text-xs text-gray-500"
                  data-testid={`data-source-table-column-gone-${index}`}
                >
                  {translator.translateText("Not in the query's result")}
                </span>
              ) : (
                <></>
              )}
            </span>
            <Icon
              icon={isOpen ? IconProp.ChevronDown : IconProp.ChevronRight}
              className="h-4 w-4 flex-none text-gray-400"
            />
          </button>
          {isNotReturned ? (
            <Button
              title="Remove"
              buttonSize={ButtonSize.Small}
              buttonStyle={ButtonStyleType.ICON}
              icon={IconProp.Trash}
              dataTestId={`data-source-table-column-remove-${index}`}
              onClick={(): void => {
                write(
                  entries.filter(
                    (candidate: DataSourceTableColumnEntry): boolean => {
                      return candidate !== entry;
                    },
                  ),
                );
              }}
            />
          ) : (
            <></>
          )}
        </div>
        {isOpen ? (
          <div id={settingsId}>{renderSettings(entry, index)}</div>
        ) : (
          <></>
        )}
      </div>
    );
  };

  if (entries.length === 0) {
    return (
      <p
        className="rounded-lg border border-dashed border-gray-200 px-3 py-4 text-center text-xs text-gray-500"
        data-testid="data-source-table-columns-empty"
      >
        {translator.translateText(
          "The columns show here once the query returns rows.",
        )}
      </p>
    );
  }

  return (
    <DraggableRows
      rowKeys={entries.map((entry: DataSourceTableColumnEntry): string => {
        return entry.setting.key;
      })}
      getRowName={(index: number): string | undefined => {
        return entries[index]?.title;
      }}
      renderRow={(index: number, grip: ReactElement | null): ReactElement => {
        return renderRow(entries[index]!, index, grip);
      }}
      onMove={(from: number, to: number): void => {
        write(moveRow(entries, from, to));
      }}
      className="divide-y divide-gray-100 overflow-hidden rounded-lg border border-gray-200"
      rowClassName="bg-white"
      dataTestId={DATA_SOURCE_TABLE_COLUMNS_TEST_ID}
    />
  );
};

export default DataSourceTableColumnsEditor;
