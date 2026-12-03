/*
 * HOW MANY MONITORS' PROBE STEPS ONE PROCESS KEEPS A SECOND (#12302).
 *
 * A claim keeps each monitor's steps as a probe is handed them on the
 * monitor (MonitorProbeService.attachMonitorStepsToClaimedRows), the first
 * time it finds them missing. That keep is a write of the monitor's row -
 * most often not a HOT one, so an entry in each of "Monitor"'s two dozen
 * indexes - and once the release that brings them is out, every monitor has
 * its first at its first check: on a large install, thousands of writes a
 * second for the first minutes, landing with the release.
 *
 * So each process keeps at most PROBE_STEPS_KEPT_AT_ONCE at once - every
 * monitor of a small install, at its first check - and then
 * PROBE_STEPS_KEPT_PER_SECOND a second. A monitor past the pace is handed
 * its whole steps, as before (the route strips them), and kept at a later
 * claim. Edits to monitors' steps are rare; this paces the first round.
 */

export const PROBE_STEPS_KEPT_AT_ONCE: number = 1000;
export const PROBE_STEPS_KEPT_PER_SECOND: number = 100;

const MS_IN_SECOND: number = 1000;

export default class ProbeMonitorStepsPace {
  private readonly perSecond: number;
  private readonly atOnce: number;
  private readonly now: () => number;
  private available: number;
  private countedAt: number;

  public constructor(data?: {
    perSecond?: number;
    atOnce?: number;
    // The time in milliseconds; Date.now unless a test gives its own clock.
    now?: () => number;
  }) {
    this.perSecond = data?.perSecond ?? PROBE_STEPS_KEPT_PER_SECOND;
    this.atOnce = data?.atOnce ?? PROBE_STEPS_KEPT_AT_ONCE;
    this.now = data?.now || Date.now;
    this.available = this.atOnce;
    this.countedAt = this.now();
  }

  /*
   * How many of `wanted` may be made and kept now - all of them while there
   * is room - taken from the room the pace has built up since it was last
   * asked, never more than PROBE_STEPS_KEPT_AT_ONCE.
   */
  public take(wanted: number): number {
    const now: number = this.now();
    // A clock set back builds up nothing.
    const elapsedMs: number = Math.max(0, now - this.countedAt);

    this.available = Math.min(
      this.atOnce,
      this.available + (elapsedMs * this.perSecond) / MS_IN_SECOND,
    );
    this.countedAt = now;

    const taken: number = Math.max(
      0,
      Math.min(Math.floor(this.available), Math.floor(wanted)),
    );

    this.available -= taken;

    return taken;
  }
}
