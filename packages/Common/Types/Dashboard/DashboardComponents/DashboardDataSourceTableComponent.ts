import DataSourceQueryConfig from "../../DataSource/DataSourceQueryConfig";
import ObjectID from "../../ObjectID";
import DashboardComponentType from "../DashboardComponentType";
import { DashboardValueMappings } from "../DashboardValueMapping";
import BaseComponent from "./DashboardBaseComponent";
import {
  TableColumnThresholds,
  TableThresholdStyle,
} from "./DashboardTableComponent";

/*
 * How the table shows one of the columns its query returns (issue #22006):
 * whether, under which name, and how its values read. The columns
 * themselves are the query's, so a setting names the one it is about by its
 * key, and one the query no longer returns is kept until someone removes it.
 */
export interface DataSourceTableColumnSetting {
  // The returned column's key (DataSourceTableColumn.key).
  key: string;
  // Its header. Left out, the name the query gives it.
  header?: string | undefined;
  // A hidden column still sorts the rows.
  isHidden?: boolean | undefined;
  // A column of numbers: what follows each, "%" or "ms". It scales nothing.
  unit?: string | undefined;
  // Left out: whole numbers whole, any other to four decimals.
  decimals?: number | undefined;
  // As a metric table's column has them (TableColumn.thresholds).
  thresholds?: TableColumnThresholds | undefined;
  // The words and the colors its values show as.
  valueMappings?: DashboardValueMappings | undefined;
}

/*
 * Tabular rows straight from a Data Source query. Columns come from the
 * query result — the connector normalizes every source into
 * DataSourceTableResult — and the widget only says how each is shown. The
 * equivalent over OneUptime metrics (columns, formulas, group-by) is
 * DashboardTableComponent.
 *
 * On a public dashboard only a query of this project's own metrics is drawn
 * (issue #10226).
 */
export default interface DashboardDataSourceTableComponent
  extends BaseComponent {
  componentType: DashboardComponentType.DataSourceTable;
  componentId: ObjectID;
  arguments: {
    query?: DataSourceQueryConfig | undefined;
    tableTitle?: string | undefined;
    tableDescription?: string | undefined;
    /*
     * Client-side cap on rendered rows, applied after sorting so "top 10 by
     * this column" works. The connector's own row cap still applies first —
     * this only trims what the widget draws. Absent ⇒ render every row the
     * query returned.
     */
    maxRows?: number | undefined;
    /*
     * The columns as they are shown, in their order. A returned column that
     * is not among them comes after them, shown - but for the time the
     * query was read at (DataSourceTableColumn.isQueryTime). Absent ⇒ a
     * widget saved before columns had settings: every column, as returned.
     */
    columns?: Array<DataSourceTableColumnSetting> | undefined;
    /*
     * How every column's thresholds color a value past them, as on a metric
     * table: the number (Text, when left out) or the whole cell.
     */
    thresholdStyle?: TableThresholdStyle | undefined;
  };
}
