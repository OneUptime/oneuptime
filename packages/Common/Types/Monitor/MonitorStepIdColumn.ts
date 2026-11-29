/*
 * The name a monitor check's rows give their step under (#10906), and the
 * column the metric table keeps it in (#11581). A module of its own, with
 * nothing to import, so the Metric model can read it: MonitorStepSeries,
 * which says how a window reads a step's rows, imports the monitor's steps,
 * and through them the metric query types that import the model.
 */

// The attribute every row a check writes names its step under.
export const MONITOR_STEP_ID_ATTRIBUTE: string = "monitorStepId";

/*
 * THE STEP IN A COLUMN OF ITS OWN (#11581).
 *
 * The metric table keeps each row's step in a column beside the attributes
 * map, named as the attribute is, which is what a window of one step filters
 * by: a column of short, mostly empty strings, where the map is the table's
 * widest column (MetricService.readMonitorWindowRows). Nothing writes it.
 * ClickHouse fills it from the row's attributes as it stores the row, and
 * reads a part stored before the column existed the same way, so a row names
 * the same step either way - "" for one that names none, as the map reads a
 * missing key.
 */
export const MONITOR_STEP_ID_COLUMN: string = MONITOR_STEP_ID_ATTRIBUTE;

export const MONITOR_STEP_ID_COLUMN_DEFAULT_EXPRESSION: string = `attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`;
