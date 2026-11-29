import { JSONObject } from "../../Types/JSON";
import { SeriesLabelAttributes } from "../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import { readOwnValue, writeOwnValue } from "../LookupTable";
import { PROMQL_METRIC_NAME_LABEL } from "./PromQLAst";
import {
  PromQLLabelOrigin,
  PromQLLabelOriginAttribute,
  PromQLLabelsWithOrigins,
} from "./PromQLMetricNames";

/*
 * WHICH ATTRIBUTES A PROMQL SERIES' LABELS CAME FROM (#10559).
 *
 * PromQL names a series' labels the way Prometheus' OpenTelemetry
 * translation does (attributesToPromQLLabels): every character of an
 * attribute's key a label name cannot hold becomes an underscore, so the
 * resource's `resource.host.name` is the label `resource_host_name`, and
 * `job` and `instance` are made from the resource's service. Logs and
 * spans carry the attributes, not the labels: a link that asked for
 * `resource_host_name` found no log line and no span.
 *
 * Read back, a label is ambiguous - `resource_host_name` may have been
 * `resource.host.name`, `resource.host_name` or a key that really has
 * underscores - so it is never guessed. The rows a check reads say it:
 * each one's labels are made from its attributes, and this keeps, for each
 * label and value, the attributes that made it. A series the expression
 * returns is then read back label by label, by what made that very value:
 *
 *   - one origin, in every row it was read from: its attributes, as they
 *     were stored (a label two keys joined, `x;y`, is both of them);
 *   - more than one (`http.route` in one row, `http_route` in another,
 *     with the same value): not carried, no one key is the label's;
 *   - none (a label the expression made, by label_replace or count_values,
 *     or an absent()'s): not carried;
 *   - a label only a metric has - its name, a histogram bucket's `le`, a
 *     summary's `quantile` - is no attribute, and is not carried either.
 *
 * Kept for one check, by the series source that reads its rows
 * (PromQLMetricSeriesSource), and read once its series are judged
 * (PromQLMetricMonitor).
 */

// Labels a metric's series has that no log line or span does.
export const PROMQL_METRIC_ONLY_LABELS: ReadonlySet<string> = new Set<string>([
  PROMQL_METRIC_NAME_LABEL,
  "le",
  "quantile",
]);

// A label value two different origins made: no one origin is its.
const AMBIGUOUS: "ambiguous" = "ambiguous";

type RecordedOrigin = PromQLLabelOrigin | typeof AMBIGUOUS;

const isSameOrigin: (a: PromQLLabelOrigin, b: PromQLLabelOrigin) => boolean = (
  a: PromQLLabelOrigin,
  b: PromQLLabelOrigin,
): boolean => {
  if (a.length !== b.length) {
    return false;
  }

  return a.every(
    (attribute: PromQLLabelOriginAttribute, index: number): boolean => {
      return (
        attribute.key === b[index]!.key && attribute.value === b[index]!.value
      );
    },
  );
};

export default class PromQLLabelOrigins {
  // Label -> value -> the attributes that made it, or AMBIGUOUS.
  private readonly origins: Map<string, Map<string, RecordedOrigin>> =
    new Map();

  // The labels of one row the series source read, with their origins.
  public record(row: PromQLLabelsWithOrigins): void {
    for (const label of Object.keys(row.origins)) {
      const origin: PromQLLabelOrigin | undefined = readOwnValue(
        row.origins,
        label,
      );
      const value: string | undefined = readOwnValue(row.labels, label);

      if (!origin || origin.length === 0 || !value) {
        continue;
      }

      let byValue: Map<string, RecordedOrigin> | undefined =
        this.origins.get(label);

      if (!byValue) {
        byValue = new Map<string, RecordedOrigin>();
        this.origins.set(label, byValue);
      }

      const seen: RecordedOrigin | undefined = byValue.get(value);

      if (seen === undefined) {
        byValue.set(value, origin);
      } else if (seen !== AMBIGUOUS && !isSameOrigin(seen, origin)) {
        byValue.set(value, AMBIGUOUS);
      }
    }
  }

  // The attributes one label's value came from, or null when no one origin is its.
  public originOf(label: string, value: string): PromQLLabelOrigin | null {
    const seen: RecordedOrigin | undefined = this.origins.get(label)?.get(value);

    return seen === undefined || seen === AMBIGUOUS ? null : seen;
  }

  /*
   * A series' labels read back to the attributes they came from (above),
   * label by label in name order. Two labels that say different values
   * for one attribute (an expression that joined two series) leave that
   * attribute out, and neither label is carried.
   */
  public attributesOf(labels: JSONObject): SeriesLabelAttributes {
    const attributes: Record<string, string> = {};
    const notCarried: Array<string> = [];
    // The labels that named each attribute, to leave out with it.
    const labelsOfKey: Map<string, Array<string>> = new Map();
    const conflictingKeys: Set<string> = new Set<string>();

    const leaveOut: (label: string) => void = (label: string): void => {
      if (!notCarried.includes(label)) {
        notCarried.push(label);
      }
    };

    for (const label of Object.keys(labels).sort()) {
      const raw: unknown = readOwnValue(labels, label);
      const value: string =
        raw === null || raw === undefined ? "" : String(raw);

      // In PromQL an empty label is an absent one.
      if (!value) {
        continue;
      }

      const origin: PromQLLabelOrigin | null = PROMQL_METRIC_ONLY_LABELS.has(
        label,
      )
        ? null
        : this.originOf(label, value);

      if (!origin) {
        leaveOut(label);
        continue;
      }

      for (const attribute of origin) {
        const named: Array<string> = labelsOfKey.get(attribute.key) || [];
        named.push(label);
        labelsOfKey.set(attribute.key, named);

        if (conflictingKeys.has(attribute.key)) {
          continue;
        }

        const existing: string | undefined = readOwnValue(
          attributes,
          attribute.key,
        );

        if (existing === undefined) {
          writeOwnValue(attributes, attribute.key, attribute.value);
        } else if (existing !== attribute.value) {
          conflictingKeys.add(attribute.key);
        }
      }
    }

    for (const key of conflictingKeys) {
      delete attributes[key];

      for (const label of labelsOfKey.get(key) || []) {
        leaveOut(label);
      }
    }

    notCarried.sort();

    return { attributes, notCarried };
  }
}
