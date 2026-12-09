import GlobalProbeAddToMonitorsUtil, {
  GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE,
} from "../../../Types/Probe/GlobalProbeAddToMonitors";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * ADD TO EXISTING MONITORS, AS THE SERVER AND THE ADMIN DASHBOARD SAY IT
 * (#12954).
 *
 * The dialog on Settings > Global Probes asks how many monitors a global
 * probe would be added to, then adds it, and says to how many. Both answers
 * travel as JSON: what the server writes is what the dashboard reads, and a
 * count that is not one reads as none, so the dialog never says a number the
 * server did not send.
 */

describe("Add to Existing Monitors, between the server and the dashboard", () => {
  test("is asked and done at its own route, after the probe's", () => {
    expect(GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE).toBe(
      "/add-to-existing-monitors",
    );
  });

  test("how many monitors it would add the probe to reads as the server wrote it", () => {
    const json: JSONObject = GlobalProbeAddToMonitorsUtil.previewToJSON({
      monitorCount: 1234,
    });

    expect(json).toEqual({ monitorCount: 1234 });
    expect(GlobalProbeAddToMonitorsUtil.previewFromJSON(json)).toEqual({
      monitorCount: 1234,
    });
  });

  test("how many it added the probe to reads as the server wrote it", () => {
    const json: JSONObject = GlobalProbeAddToMonitorsUtil.resultToJSON({
      addedMonitorCount: 7,
    });

    expect(json).toEqual({ addedMonitorCount: 7 });
    expect(GlobalProbeAddToMonitorsUtil.resultFromJSON(json)).toEqual({
      addedMonitorCount: 7,
    });
  });

  test.each([
    ["nothing", undefined],
    ["null", null],
    ["no count", {}],
    ["a count as text", { monitorCount: "12", addedMonitorCount: "12" }],
    ["a negative count", { monitorCount: -3, addedMonitorCount: -3 }],
    [
      "a count that is not a number",
      { monitorCount: Number.NaN, addedMonitorCount: Number.POSITIVE_INFINITY },
    ],
  ])(
    "an answer with %s reads as none",
    (_label: string, json: JSONObject | null | undefined) => {
      expect(GlobalProbeAddToMonitorsUtil.previewFromJSON(json)).toEqual({
        monitorCount: 0,
      });
      expect(GlobalProbeAddToMonitorsUtil.resultFromJSON(json)).toEqual({
        addedMonitorCount: 0,
      });
    },
  );

  test("a count with a fraction reads as the whole monitors", () => {
    expect(
      GlobalProbeAddToMonitorsUtil.previewFromJSON({ monitorCount: 3.9 }),
    ).toEqual({ monitorCount: 3 });
  });
});
