import GlobalProbeMonitorMoveUtil, {
  GlobalProbeMonitorMoveResult,
} from "../../../Types/Probe/GlobalProbeMonitorMove";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * What Move Monitors answers (#12952), as the server writes it and the Admin
 * Dashboard reads it: how many monitors moved, and how many already ran on
 * both. A count that is not one is read as 0, never as a number the toast
 * would say.
 */
describe("GlobalProbeMonitorMoveUtil", () => {
  test("reads back what it writes", () => {
    const result: GlobalProbeMonitorMoveResult = {
      movedMonitorCount: 42,
      alreadyOnTargetMonitorCount: 3,
    };

    expect(
      GlobalProbeMonitorMoveUtil.fromJSON(
        GlobalProbeMonitorMoveUtil.toJSON(result),
      ),
    ).toEqual(result);
  });

  test.each([
    ["nothing", undefined],
    ["null", null],
    ["an empty answer", {}],
    [
      "counts that are not numbers",
      { movedMonitorCount: "12", alreadyOnTargetMonitorCount: true },
    ],
    [
      "counts below zero, or not finite",
      { movedMonitorCount: -1, alreadyOnTargetMonitorCount: Infinity },
    ],
  ])("reads %s as nothing moved", (_label: string, json: unknown) => {
    expect(
      GlobalProbeMonitorMoveUtil.fromJSON(json as JSONObject | null),
    ).toEqual({
      movedMonitorCount: 0,
      alreadyOnTargetMonitorCount: 0,
    });
  });

  test("reads a fraction as the whole count below it", () => {
    expect(
      GlobalProbeMonitorMoveUtil.fromJSON({
        movedMonitorCount: 2.9,
        alreadyOnTargetMonitorCount: 1.1,
      }),
    ).toEqual({ movedMonitorCount: 2, alreadyOnTargetMonitorCount: 1 });
  });
});
