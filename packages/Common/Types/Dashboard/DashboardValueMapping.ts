/*
 * A value said in words and a color (issues #22006, #16498): "DOWN" in red
 * where a number says 101, the number itself in green from 0 to 80,
 * "Unknown" where there is no number at all.
 *
 * One shape wherever a dashboard draws a single value - the Value and the
 * Data Source Value widget, a metric table's columns and a Data Source
 * table's - with one editor (Canvas/ValueMappingsEditor) and one reading
 * (Utils/Dashboard/ValueMappings).
 */

// Which values a mapping is about.
export enum DashboardValueMappingMatch {
  // One value: a number, or a text column's word.
  Value = "Value",
  // Every number from one to another, both included.
  Range = "Range",
  // No value at all.
  NoData = "NoData",
}

export interface DashboardValueMapping {
  match: DashboardValueMappingMatch;
  // match === Value: the value as the widget shows it, "101" or "true".
  value?: string | undefined;
  /*
   * match === Range: its two ends. One left out is open: from 95 alone is
   * every number from 95 up.
   */
  from?: number | undefined;
  to?: number | undefined;
  // The words shown for it. Left out, the value itself stays, in the color.
  text?: string | undefined;
  /*
   * A color code ("#ef4444"). Left out, the words take the color the value
   * has without the mapping: a threshold's, or none.
   */
  color?: string | undefined;
}

/*
 * A widget's, or a table column's, mappings, in their order: the first that
 * fits a value is the one in force (ValueMappings.findValueMapping).
 */
export interface DashboardValueMappings {
  mappings: Array<DashboardValueMapping>;
  // Whether the value stays beside its words. Left out, only the words show.
  isValueShown?: boolean | undefined;
}
