/*
 * How long something may send nothing before it is called silent, and so how
 * old a reading may be that still says how things are now.
 *
 * What has a collector or an agent sends every minute. A host, a vCenter, an
 * XCP-ng pool or an OpenStack cloud that a probe reads sends as often as it
 * is read, every 1 to 60 minutes, and between two readings nothing is wrong
 * with it. The server calls a record disconnected by the same rule
 * (probe_readings.rs).
 */

const MINUTE_IN_MS: number = 60 * 1000;

export const SILENT_AFTER_MS: number = 15 * MINUTE_IN_MS;

// "Probe" in every kind's collection method.
const READ_BY_A_PROBE: string = "Probe";

// How a host's readings come, as its columns say it.
export interface ProbeReadRecord {
  collectionMethod?: string | null | undefined;
  collectionIntervalInMinutes?: number | null | undefined;
}

/*
 * Once two readings in a row are missing, the second one for five minutes,
 * and never sooner than what sends every minute.
 */
export function getSilentAfterMs(record: ProbeReadRecord): number {
  if (record.collectionMethod !== READ_BY_A_PROBE) {
    return SILENT_AFTER_MS;
  }
  const readEvery: number = Number(record.collectionIntervalInMinutes) || 0;
  return Math.max(SILENT_AFTER_MS, (2 * readEvery + 5) * MINUTE_IN_MS);
}

// The longest any of them may send nothing: what is read once an hour.
export const LONGEST_SILENT_AFTER_MS: number = getSilentAfterMs({
  collectionMethod: READ_BY_A_PROBE,
  collectionIntervalInMinutes: 60,
});

// A vCenter, a pool or a cloud, as it is read with each of its parts.
export interface ReportingSource {
  collectionMethod?: string | null | undefined;
  otelCollectorStatus?: string | null | undefined;
  lastSeenAt?: Date | string | null | undefined;
}

/*
 * The time the ages of its parts' readings are counted to. That is now; or,
 * for a source a probe reads, its last report, for as long as the server
 * calls it connected: what came with that report is how its parts are until
 * the next one is overdue.
 */
export function getReadingsCountedTo(
  source: ReportingSource | null | undefined,
  now: Date,
): Date {
  if (
    source?.collectionMethod !== READ_BY_A_PROBE ||
    source.otelCollectorStatus !== "connected" ||
    !source.lastSeenAt
  ) {
    return now;
  }
  const lastSeenAt: Date = new Date(source.lastSeenAt);
  return lastSeenAt.getTime() < now.getTime() ? lastSeenAt : now;
}
