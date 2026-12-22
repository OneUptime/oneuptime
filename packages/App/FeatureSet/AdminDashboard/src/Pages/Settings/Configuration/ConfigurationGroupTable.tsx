import { ConfigurationRow } from "Common/Types/Configuration/ConfigurationAnswer";
import Card from "Common/UI/Components/Card/Card";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * One group of Settings > Configuration (#12880): a card of the group's
 * settings, a row each, whose columns a person sizes as every table's
 * (Common's Table/ColumnResize). Every group's table keeps its widths under
 * one key, so the columns line up from card to card.
 *
 * Each row's id is the setting's name: a link to the page with #NAME, as
 * OneUptime Health's findings about a setting make, lands on it.
 */

// The key every group's widths are remembered under.
const WIDTHS_KEY: string = "admin-settings-configuration";

export interface ConfigurationColumn {
  id: string;
  title: string;
  kind: ColumnWidthKind;
  getCell: (row: ConfigurationRow) => ReactElement;
}

export interface ComponentProps {
  title: string;
  rows: Array<ConfigurationRow>;
  columns: Array<ConfigurationColumn>;
  // The setting a link to the page named (#NAME): its row is marked.
  linked: string;
}

const ConfigurationGroupTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const sizedColumns: ResizableColumns = useResizableColumns({
    tableKey: WIDTHS_KEY,
    columns: props.columns.map((column: ConfigurationColumn, index: number) => {
      return { id: column.id, cellNumber: index + 1, kind: column.kind };
    }),
  });

  const rowClassNameOf: (row: ConfigurationRow) => string = (
    row: ConfigurationRow,
  ): string => {
    if (row.name === props.linked) {
      return "bg-indigo-50";
    }

    return row.warning || row.roles.length > 0 ? "bg-amber-50/40" : "";
  };

  return (
    <Card title={props.title}>
      <div className="-mx-6 -mb-6 overflow-x-auto">
        {sizedColumns.styles}
        <table
          className={`${sizedColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-sm`}
          {...sizedColumns.tableAttributes}
        >
          <thead className="bg-gray-50">
            <tr className="text-left text-xs font-medium uppercase text-gray-500">
              {props.columns.map(
                (column: ConfigurationColumn): ReactElement => {
                  return (
                    <ResizableHeaderCell
                      key={column.id}
                      className="px-6 py-2"
                      resize={sizedColumns.getResize(
                        column.id,
                        column.title,
                        column.kind,
                      )}
                    >
                      <span>{column.title}</span>
                    </ResizableHeaderCell>
                  );
                },
              )}
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-100">
            {props.rows.map((row: ConfigurationRow): ReactElement => {
              return (
                <tr
                  key={row.name}
                  id={row.name}
                  className={rowClassNameOf(row)}
                >
                  {props.columns.map(
                    (column: ConfigurationColumn): ReactElement => {
                      return (
                        <td key={column.id} className="px-6 py-3 align-top">
                          {column.getCell(row)}
                        </td>
                      );
                    },
                  )}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </Card>
  );
};

export default ConfigurationGroupTable;
