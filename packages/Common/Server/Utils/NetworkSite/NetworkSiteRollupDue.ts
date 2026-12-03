import ObjectID from "../../../Types/ObjectID";
import { NetworkDeviceMonitoringMethodUtil } from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import { DeviceHealthGroup } from "../NetworkDevice/DeviceHealthAggregation";

/*
 * WHEN A NETWORK SITE'S ROLLUP IS NEXT DUE, WITH NOTHING TO SAY SO (#12374).
 *
 * A site's rollup is worked out again when something it reads changes: a
 * device's status or poll verdict, a device added, archived, removed or
 * moved, a site moved, a rollup policy edited, a maintenance window starting
 * or ending (NetworkSiteService.requestRollupsForSitesAndAncestors). One
 * thing changes the answer with no event at all: a device on the freshness
 * fallback - probe-polled, no poll outcome recorded, seen at some time -
 * reads as up until its last contact plus its window has passed, then as
 * down (DeviceReachabilityUtil). Nothing happens at that moment; only time
 * passed.
 *
 * The stale-rollup sweep (NetworkSite:RecomputeStaleRollups) used to roll
 * every site up again ten minutes after its last rollup to catch that: on a
 * real estate, every site, every ten minutes, each one aggregating its
 * whole subtree, almost always to the answer it already had, and past
 * about a thousand sites the sweep never caught up. Now each rollup notes
 * when its answer can next change on its own - the moment the first such
 * device goes stale - and the sweep rolls a site up only once that moment
 * has come (NetworkSite.nextRollupDueAt).
 *
 * A site with no such device, which is nearly every site, is next due at
 * its safety net (nextSafetyNetAt): a backstop for a change that reached no
 * event, never the way its answer is kept current.
 */

/*
 * The longest a site goes without a rollup when nothing marks it due. What
 * it catches is rare - a monitor status edited, a mark lost with Valkey -
 * and a rollup that fails is due again at once (markRollupDueNow). Each
 * quiet site costs one rollup per this many hours: on an estate of 5,000
 * quiet sites, about 35 a five-minute sweep.
 */
export const NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS: number = 12;

const SAFETY_NET_IN_MS: number =
  NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS * 60 * 60 * 1000;

/*
 * Where in every safety-net period a site's own safety net falls, in
 * milliseconds into the period: the same for the site every period, worked
 * out from its id (32-bit FNV-1a, which reads every character, so any kind
 * of id spreads, time-ordered ones included).
 *
 * Each site at a moment of its own, so an estate's quiet sites come due a
 * few at a time, evenly through the period. With the same delay for every
 * site they would come due together: an upgrade makes every site due at
 * once, and every site rolled up in that first burst would come due again
 * in the same burst every period after.
 */
export function safetyNetPhaseInMs(siteId: ObjectID | string): number {
  const id: string = siteId.toString();
  let hash: number = 0x811c9dc5;

  for (let index: number = 0; index < id.length; index++) {
    hash ^= id.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }

  return (hash >>> 0) % SAFETY_NET_IN_MS;
}

/*
 * The site's next safety-net moment after `now`: the first moment its
 * phase comes round (safetyNetPhaseInMs), never `now` itself, and at most
 * one period away.
 */
export function nextSafetyNetAt(data: {
  siteId: ObjectID | string;
  now: Date;
}): Date {
  const nowInMs: number = data.now.getTime();
  const intoPeriod: number =
    (((nowInMs - safetyNetPhaseInMs(data.siteId)) % SAFETY_NET_IN_MS) +
      SAFETY_NET_IN_MS) %
    SAFETY_NET_IN_MS;

  return new Date(nowInMs + SAFETY_NET_IN_MS - intoPeriod);
}

/*
 * A bucket whose answer the passing of time alone changes: a probe-polled
 * device with no recorded poll outcome that has been seen, and does not read
 * as stale yet. Anything else reads the same until something is written: a
 * monitor-backed device's status, a recorded verdict (DeviceReachabilityUtil
 * keeps it however old it is), a device never seen (pending), one already
 * stale.
 */
export function isOnFreshnessFallback(group: DeviceHealthGroup): boolean {
  return (
    !NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
      group.monitoringMethod,
    ) &&
    group.isReachable === null &&
    group.hasBeenSeen &&
    !group.isStale
  );
}

/*
 * When the rollup of `siteId` that read `groups` at `now` is next due with
 * no event: when the first of its devices on the freshness fallback goes
 * stale (DeviceHealthGroup.freshUntil), or the site's safety net
 * (nextSafetyNetAt), whichever is first - and never before `now`.
 */
export function nextRollupDueAt(data: {
  siteId: ObjectID | string;
  groups: Array<DeviceHealthGroup>;
  now: Date;
}): Date {
  let dueAt: Date = nextSafetyNetAt({ siteId: data.siteId, now: data.now });

  for (const group of data.groups) {
    if (
      isOnFreshnessFallback(group) &&
      group.freshUntil &&
      group.freshUntil.getTime() < dueAt.getTime()
    ) {
      dueAt = group.freshUntil;
    }
  }

  return dueAt.getTime() < data.now.getTime()
    ? new Date(data.now.getTime())
    : new Date(dueAt.getTime());
}
