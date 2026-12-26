import findMetricType from "../../../Utils/Metrics/FindMetricType";
import { describe, expect, test } from "@jest/globals";

type Known = { name?: string; unit: string };

const KNOWN: Array<Known> = [
  { name: "myshop.orders.failed", unit: "{order}" },
  { name: "custom.monitor.checkoutLatency", unit: "ms" },
  { unit: "nameless" },
];

describe("what is known of the metric that a query names", () => {
  test.each([
    ["myshop.orders.failed", "{order}"],
    // As its program writes it.
    ["MyShop.Orders.Failed", "{order}"],
    ["custom.monitor.checkoutLatency", "ms"],
    ["myshop.orders", undefined],
    ["", undefined],
    [undefined, undefined],
  ])("%j is in %j", (name: string | undefined, unit: string | undefined) => {
    expect(findMetricType(KNOWN, name)?.unit).toBe(unit);
  });

  test("nothing is found before the list is read", () => {
    expect(findMetricType(null, "myshop.orders.failed")).toBeUndefined();
    expect(findMetricType(undefined, "myshop.orders.failed")).toBeUndefined();
  });
});
