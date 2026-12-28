/** How Analytics draws logs and spans. */
export type AnalyticsChartType = "timeseries" | "toplist" | "table";

/** A chart over time can be of everything together; a list and a table are of a field's values. */
export function isFieldNeeded(chartType: AnalyticsChartType): boolean {
  return chartType !== "timeseries";
}

/** A top list counts by one field. */
export function isSecondFieldOffered(chartType: AnalyticsChartType): boolean {
  return chartType !== "toplist";
}

/**
 * The fields a chart is of. A second one stays picked while a chart that has no place for it is
 * drawn, and is there again with the next.
 */
export function getChartFields(
  chartType: AnalyticsChartType,
  picked: Array<string>,
): Array<string> {
  const fields: Array<string> = picked.filter(
    (field: string, index: number): boolean => {
      return field.length > 0 && picked.indexOf(field) === index;
    },
  );

  return isSecondFieldOffered(chartType) ? fields : fields.slice(0, 1);
}
