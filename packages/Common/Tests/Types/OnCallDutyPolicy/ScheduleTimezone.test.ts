/** @timezone America/New_York */

import { describe, expect, test } from "@jest/globals";
import {
  getDefaultLayerRotation,
  getFirstHandOffTime,
} from "../../../Types/OnCallDutyPolicy/ScheduleLayerDefaults";
import { getPagedTimezone } from "../../../Types/OnCallDutyPolicy/ScheduleTimezone";

/*
 * The zone a schedule pages in, as the server reads it. This file runs in New
 * York, whose clocks go forward on 8 March 2026: a week counted on this
 * machine's clock instead of UTC's ends an hour early there.
 */
describe("the zone a schedule pages in", () => {
  test("this machine is in New York", () => {
    expect(new Date("2026-03-03T14:30:00.000Z").getHours()).toBe(9);
  });

  test.each([
    ["Europe/Berlin", "Europe/Berlin"],
    [" Asia/Tokyo ", "Asia/Tokyo"],
    ["US/Pacific", "US/Pacific"],
    ["UTC", "UTC"],
    [undefined, "UTC"],
    [null, "UTC"],
    ["", "UTC"],
    ["Mars/Olympus", "UTC"],
  ])(
    "a schedule with %p pages in %s",
    (timezone: string | null | undefined, paged: string) => {
      expect(getPagedTimezone(timezone)).toBe(paged);
    },
  );

  test("a new layer of a schedule without one first hands off a week later in UTC", () => {
    expect(
      getFirstHandOffTime({
        startsAt: new Date("2026-03-03T14:30:00.000Z"),
        rotation: getDefaultLayerRotation(),
        timezone: undefined,
      }).toISOString(),
    ).toBe("2026-03-10T14:30:00.000Z");
  });
});
