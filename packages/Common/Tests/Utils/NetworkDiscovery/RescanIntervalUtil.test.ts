import {
  MINIMUM_RESCAN_INTERVAL_IN_MINUTES,
  clampRescanIntervalInMinutes,
} from "../../../Utils/NetworkDiscovery/RescanIntervalUtil";
import { describe, expect, it } from "@jest/globals";

/*
 * The interval a recurring discovery scan runs at, as its page says it. When
 * the next run is due is the server's to say, and tested there
 * (discovery_scan_hooks.rs).
 */

describe("clampRescanIntervalInMinutes", () => {
  it("leaves an interval at or above the floor alone", () => {
    expect(clampRescanIntervalInMinutes(15)).toBe(15);
    expect(clampRescanIntervalInMinutes(60)).toBe(60);
    expect(clampRescanIntervalInMinutes(1440)).toBe(1440);
  });

  // A scan from before the server refused less still recurs, at the floor.
  it("raises a too-short interval to the floor", () => {
    expect(clampRescanIntervalInMinutes(1)).toBe(
      MINIMUM_RESCAN_INTERVAL_IN_MINUTES,
    );
    expect(clampRescanIntervalInMinutes(14)).toBe(
      MINIMUM_RESCAN_INTERVAL_IN_MINUTES,
    );
  });

  it("reports anything that is not a cadence as no cadence", () => {
    expect(clampRescanIntervalInMinutes(0)).toBeNull();
    expect(clampRescanIntervalInMinutes(-5)).toBeNull();
    expect(clampRescanIntervalInMinutes(null)).toBeNull();
    expect(clampRescanIntervalInMinutes(undefined)).toBeNull();
    expect(clampRescanIntervalInMinutes(NaN)).toBeNull();
    expect(clampRescanIntervalInMinutes(Infinity)).toBeNull();
  });

  it("keeps the floor the whole product is sized against", () => {
    expect(MINIMUM_RESCAN_INTERVAL_IN_MINUTES).toBe(15);
  });
});
