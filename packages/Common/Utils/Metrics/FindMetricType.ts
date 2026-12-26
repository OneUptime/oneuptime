import getStoredMetricName from "./StoredMetricName";

/*
 * What is known of the metric that a query names: its unit, its kind. A
 * dashboard or an SLO made with the API may name it with capitals, as its
 * program writes it; it is stored without (StoredMetricName).
 */
export default function findMetricType<
  T extends { name?: string | null | undefined },
>(
  metricTypes: ReadonlyArray<T> | null | undefined,
  metricName: string | null | undefined,
): T | undefined {
  const name: string = getStoredMetricName(metricName || "");

  if (!name) {
    return undefined;
  }

  return (metricTypes || []).find((metricType: T): boolean => {
    return metricType.name === name;
  });
}
