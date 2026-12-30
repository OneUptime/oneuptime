import { describe, expect, test } from "@jest/globals";
import {
  DeviceHealthCounts,
  deviceAttentionCount,
  emptyDeviceHealthCounts,
  mergeDeviceHealthCounts,
} from "../../../Utils/NetworkDevice/DeviceHealthStateUtil";

/*
 * Issue #3320 — the counts that say which SITES hold a device somebody has
 * to look at, as the Dashboard adds them up. The server decides which state
 * a device is in (ou-domain-core, network_inventory/fleet.rs).
 */

describe("tallies", () => {
  test("an empty tally is all zeroes and a fresh object each time", () => {
    const first: DeviceHealthCounts = emptyDeviceHealthCounts();
    const second: DeviceHealthCounts = emptyDeviceHealthCounts();
    expect(first).toEqual({
      total: 0,
      down: 0,
      degraded: 0,
      healthy: 0,
      unknown: 0,
    });
    first.down = 5;
    expect(second.down).toBe(0);
  });

  test("merging adds field by field without touching either input", () => {
    const first: DeviceHealthCounts = {
      total: 3,
      down: 1,
      degraded: 0,
      healthy: 2,
      unknown: 0,
    };
    const second: DeviceHealthCounts = {
      total: 4,
      down: 0,
      degraded: 2,
      healthy: 1,
      unknown: 1,
    };
    expect(mergeDeviceHealthCounts(first, second)).toEqual({
      total: 7,
      down: 1,
      degraded: 2,
      healthy: 3,
      unknown: 1,
    });
    expect(first.total).toBe(3);
    expect(second.total).toBe(4);
  });

  test("attention is exactly down plus degraded — never unknown", () => {
    expect(
      deviceAttentionCount({
        total: 10,
        down: 2,
        degraded: 3,
        healthy: 1,
        unknown: 4,
      }),
    ).toBe(5);
    expect(deviceAttentionCount(emptyDeviceHealthCounts())).toBe(0);
  });
});
