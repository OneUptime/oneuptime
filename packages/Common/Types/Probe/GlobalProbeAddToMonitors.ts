import { JSONObject } from "../JSON";

/*
 * ADD TO EXISTING MONITORS: A GLOBAL PROBE PUT ON THE MONITORS THAT ARE
 * THERE ALREADY (OneUptime issue #12954, #1943).
 *
 * A global probe is put on new monitors while its Add to new monitors
 * switch is on (Probe.shouldAutoEnableProbeOnNewMonitors), in every project
 * that adds global probes to new monitors
 * (Project.doNotAddGlobalProbesByDefaultOnNewMonitors off). The monitors
 * made before it are left as they were: a master admin who adds a global
 * probe in another network or region, or one to replace the bundled ones,
 * puts it on those with Add to Existing Monitors, on Settings > Global
 * Probes (Server/Utils/Probe/GlobalProbeAddToMonitors).
 *
 * It goes on the monitors a new monitor would have been given it as: every
 * monitor that probes check (MonitorTypeHelper.isProbableMonitor), in every
 * project that adds global probes to new monitors, but for one made for a
 * network device, which keeps the probe that reaches the device
 * (DeviceMonitorDuplicateCheck.getAddressMonitorProbes). A monitor that has
 * it already is left as it is, so adding again adds nothing. A monitor
 * someone took it off gets it back: nothing remembers that it was taken off.
 *
 * The dialog first asks how many monitors that is (GET), so its question
 * says it, then adds it (POST).
 */

// Where the dialog asks and adds, after /probe/<id of the global probe>.
export const GLOBAL_PROBE_ADD_TO_MONITORS_ROUTE: string =
  "/add-to-existing-monitors";

// What the dialog asks before it adds.
export interface GlobalProbeAddToMonitorsPreview {
  // Monitors the probe would be added to now.
  monitorCount: number;
}

// What adding did.
export interface GlobalProbeAddToMonitorsResult {
  // Monitors the probe was added to.
  addedMonitorCount: number;
}

// A count the server sent, or 0 for anything that is not one.
const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

export default class GlobalProbeAddToMonitorsUtil {
  public static previewToJSON(
    preview: GlobalProbeAddToMonitorsPreview,
  ): JSONObject {
    return {
      monitorCount: preview.monitorCount,
    };
  }

  // The server's answer to the question, as the Admin Dashboard reads it.
  public static previewFromJSON(
    json: JSONObject | null | undefined,
  ): GlobalProbeAddToMonitorsPreview {
    return {
      monitorCount: readCount(json?.["monitorCount"]),
    };
  }

  public static resultToJSON(
    result: GlobalProbeAddToMonitorsResult,
  ): JSONObject {
    return {
      addedMonitorCount: result.addedMonitorCount,
    };
  }

  // The server's answer to adding, as the Admin Dashboard reads it.
  public static resultFromJSON(
    json: JSONObject | null | undefined,
  ): GlobalProbeAddToMonitorsResult {
    return {
      addedMonitorCount: readCount(json?.["addedMonitorCount"]),
    };
  }
}
