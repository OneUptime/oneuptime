import { ProbeConnectionStatus } from "../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../Types/Date";

/*
 * Which probes a brand-new monitor starts out with.
 *
 * The server applies this same rule in
 * MonitorService.addDefaultProbesToMonitor (as a database query rather than a
 * filter over a list, and isGoneGlobalProbe over what it read). The create
 * form uses it to pre-select the probe picker, so what the user sees before
 * pressing "Create Monitor" is what they would have got anyway - and can now
 * change.
 */

export interface ProbeSelectionCandidate {
  id: string;
  isGlobalProbe: boolean;
  shouldAutoEnableProbeOnNewMonitors: boolean;
  /*
   * Where the probe stands, as the probe lists read it: a global probe
   * Disconnected for more than a day is left out (isGoneGlobalProbe). Left
   * out of the candidate, nothing is known, and the probe is kept.
   */
  connectionStatus?: ProbeConnectionStatus | string | null | undefined;
  lastAlive?: Date | string | null | undefined;
}

/*
 * How long a global probe has not reported before new monitors are no
 * longer given it (#12952): a day.
 */
export const GONE_GLOBAL_PROBE_AFTER_MS: number = 24 * 60 * 60 * 1000;

export default class MonitorProbeSelectionUtil {
  /*
   * A probe is auto-enabled on new monitors when it opts in with
   * shouldAutoEnableProbeOnNewMonitors - except that global probes are skipped
   * entirely for projects that turned off "add global probes by default", and
   * a global probe gone for more than a day (isGoneGlobalProbe) is skipped
   * for every project.
   */
  public static getDefaultSelectedProbeIds(data: {
    probes: Array<ProbeSelectionCandidate>;
    doNotAddGlobalProbesByDefaultOnNewMonitors?: boolean | undefined;
    // When it is, for how long a probe has been gone: now by default.
    now?: Date | undefined;
  }): Array<string> {
    const skipGlobalProbes: boolean =
      data.doNotAddGlobalProbesByDefaultOnNewMonitors === true;
    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    const selected: Array<string> = [];

    for (const probe of data.probes || []) {
      if (!probe || !probe.id) {
        continue;
      }

      if (!probe.shouldAutoEnableProbeOnNewMonitors) {
        continue;
      }

      if (probe.isGlobalProbe && skipGlobalProbes) {
        continue;
      }

      if (MonitorProbeSelectionUtil.isGoneGlobalProbe(probe, now)) {
        continue;
      }

      selected.push(probe.id);
    }

    return MonitorProbeSelectionUtil.dedupeProbeIds(selected);
  }

  /*
   * A global probe that reported once and has not for more than a day
   * (GONE_GLOBAL_PROBE_AFTER_MS), and is Disconnected (#12952). A global
   * probe that comes back under a new key registers as a new probe of the
   * same name, and leaves its old one Disconnected for good; every new
   * monitor was still given the old one, so it was never checked from
   * there. A probe that never reported (no lastAlive) is kept, as it always
   * was: it is one a master admin added and has not started yet, and checks
   * its monitors from the moment it starts. A custom probe is the project's
   * own choice, and is kept too.
   */
  public static isGoneGlobalProbe(
    probe: ProbeSelectionCandidate,
    now: Date,
  ): boolean {
    if (!probe.isGlobalProbe) {
      return false;
    }

    if (probe.connectionStatus !== ProbeConnectionStatus.Disconnected) {
      return false;
    }

    if (!probe.lastAlive) {
      return false;
    }

    let lastAlive: Date;

    try {
      lastAlive = OneUptimeDate.fromString(probe.lastAlive);
    } catch {
      return false;
    }

    if (isNaN(lastAlive.getTime())) {
      return false;
    }

    return now.getTime() - lastAlive.getTime() > GONE_GLOBAL_PROBE_AFTER_MS;
  }

  /*
   * Probe ids reach the server as plain strings and the same probe can be
   * offered by more than one source, so duplicates have to go: MonitorProbe
   * has no unique index and MonitorProbeService rejects the second insert with
   * "Probe is already added to this monitor."
   */
  public static dedupeProbeIds(probeIds: Array<string>): Array<string> {
    const seen: Set<string> = new Set<string>();
    const deduped: Array<string> = [];

    for (const probeId of probeIds || []) {
      if (!probeId || seen.has(probeId)) {
        continue;
      }

      seen.add(probeId);
      deduped.push(probeId);
    }

    return deduped;
  }
}
