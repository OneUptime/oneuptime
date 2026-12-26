/*
 * THE NAME A METRIC IS STORED UNDER.
 *
 * What a program or an exporter sends is stored in lower case, whatever case
 * it was sent in: `MyShop.Orders.Failed` is stored as `myshop.orders.failed`.
 * What OneUptime measures itself, and what the script of a monitor captures
 * (`custom.monitor.<name>`), is stored as it is named.
 *
 * A monitor keeps its metric's name as it was written, which one made by the
 * API or by Terraform may have in any case. It is read by this name, by the
 * server (ou-model-hooks, stored_metric_name.rs) and by the charts here.
 */
const STORED_AS_NAMED: Array<string> = ["oneuptime.", "custom.monitor."];

type GetStoredMetricNameFunction = (metricName: string) => string;

const getStoredMetricName: GetStoredMetricNameFunction = (
  metricName: string,
): string => {
  const name: string = metricName.trim();

  const isStoredAsNamed: boolean = STORED_AS_NAMED.some(
    (prefix: string): boolean => {
      return name.startsWith(prefix);
    },
  );

  return isStoredAsNamed ? name : name.toLowerCase();
};

export default getStoredMetricName;
