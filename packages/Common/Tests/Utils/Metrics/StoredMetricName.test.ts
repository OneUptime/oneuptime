import getStoredMetricName from "../../../Utils/Metrics/StoredMetricName";
import { describe, expect, test } from "@jest/globals";

/*
 * The name a metric is stored under. The server's own test of the same
 * (ou-model-hooks, stored_metric_name.rs) has these cases too.
 */
describe("the name a metric is stored under", () => {
  test.each([
    ["MyShop.Orders.Failed", "myshop.orders.failed"],
    ["powerstore_hardware_Drive_state", "powerstore_hardware_drive_state"],
    ["system.cpu.utilization", "system.cpu.utilization"],
    // Typed with a space beside it.
    [" MyShop.Orders ", "myshop.orders"],
    // A monitor's script names it, and it is stored as that.
    ["custom.monitor.checkoutLatency", "custom.monitor.checkoutLatency"],
    // What OneUptime measures itself.
    ["oneuptime.incident.count", "oneuptime.incident.count"],
    ["", ""],
  ])("%j is stored as %j", (written: string, stored: string) => {
    expect(getStoredMetricName(written)).toBe(stored);
  });
});
