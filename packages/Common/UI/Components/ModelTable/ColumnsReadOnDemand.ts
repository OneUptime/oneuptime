import Columns from "./Columns";
import ModelTableColumn from "./Column";
import { applyColumnPreference, ColumnPreference } from "./ColumnPreference";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import GenericObject from "../../../Types/GenericObject";

/*
 * THE COLUMNS A LIST READS ONLY WHILE IT SHOWS THEM (Column.isReadOnDemand,
 * #22020).
 *
 * A list reads every column it declares, shown or not. The two the shared
 * table adds to every list of records - who created a record, and when -
 * would have every list of the product join its creators for columns most
 * people never switch on. So those are asked for once they are shown.
 *
 * Switched on, the rows on screen lack their values: they are read again,
 * and the column joins the table with them. A row a person selected on
 * another page lacks them too, and is read again as well - its Export CSV
 * would hold an empty cell for what the record does say.
 */

// The list's columns of this kind that it shows, and the reader may read.
export const getShownColumnsReadOnDemand: <
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  columns: Columns<TBaseModel>;
  preference: ColumnPreference | null;
  isReadable: (column: ModelTableColumn<TBaseModel>) => boolean;
}) => Columns<TBaseModel> = <
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  columns: Columns<TBaseModel>;
  preference: ColumnPreference | null;
  isReadable: (column: ModelTableColumn<TBaseModel>) => boolean;
}): Columns<TBaseModel> => {
  const isAnyReadOnDemand: boolean = data.columns.some(
    (column: ModelTableColumn<TBaseModel>): boolean => {
      return Boolean(column.isReadOnDemand);
    },
  );

  if (!isAnyReadOnDemand) {
    return [];
  }

  return applyColumnPreference<TBaseModel>({
    columns: data.columns,
    preference: data.preference,
  }).filter((column: ModelTableColumn<TBaseModel>): boolean => {
    /*
     * Never one the reader may not read: the server refuses a whole list
     * for one such field, and a layout made for everyone may show it.
     */
    return Boolean(column.isReadOnDemand) && data.isReadable(column);
  });
};

/*
 * Which of those columns each row was read with, by the row itself: a row
 * read again is another object, and one no longer held is forgotten.
 */
export default class ColumnsReadOnDemand<TRow extends GenericObject> {
  private readonly columnIdsByRow: WeakMap<TRow, ReadonlySet<string>> =
    new WeakMap<TRow, ReadonlySet<string>>();

  public onRowsRead(
    rows: ReadonlyArray<TRow>,
    columnIds: ReadonlyArray<string>,
  ): void {
    if (columnIds.length === 0) {
      return;
    }

    const ids: ReadonlySet<string> = new Set<string>(columnIds);

    for (const row of rows) {
      this.columnIdsByRow.set(row, ids);
    }
  }

  // The rows read without one of these columns.
  public getRowsWithout(
    rows: ReadonlyArray<TRow>,
    columnIds: ReadonlyArray<string>,
  ): Array<TRow> {
    if (columnIds.length === 0) {
      return [];
    }

    return rows.filter((row: TRow): boolean => {
      const read: ReadonlySet<string> | undefined =
        this.columnIdsByRow.get(row);

      return columnIds.some((columnId: string): boolean => {
        return !read?.has(columnId);
      });
    });
  }
}
