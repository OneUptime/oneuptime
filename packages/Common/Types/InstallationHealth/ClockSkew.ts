import ProbeBehindUtil, { ProbeBehindByUnit } from "../Probe/ProbeBehind";
import { translationKey } from "../Translator";

/*
 * WHETHER THE CLOCKS ONEUPTIME COMPARES AGREE (#12781).
 *
 * OneUptime compares times written by different clocks: each app and worker
 * process's own, PostgreSQL's now() (which some records use on purpose),
 * ClickHouse's (its TTLs), Valkey's. A host without time sync - a VM
 * restored from a snapshot, a node whose chrony stopped - makes monitors
 * and probes look late or offline, heartbeats arrive "from the future",
 * telemetry fall outside the window a chart or a monitor reads, two-factor
 * codes fail and scheduled work run early or late, each debugged on its
 * own.
 *
 * So OneUptime Health reads each datastore's clock beside the others it
 * reads (Server/Utils/InstanceHealth/ClockReadings): one query each, in
 * parallel, timed, and taken to be read halfway through its round trip.
 * That is right to within half the round trip, so only what is past that
 * counts: a slow read never makes clocks that agree look apart. Past
 * CLOCK_SKEW_WARN_MS a pair is worth a look, past CLOCK_SKEW_FIX_MS
 * something to fix (InstallationHealth's clockFindings), naming the app
 * that checked and the datastore, and by how much.
 *
 * On Docker Compose every container reads the host's clock, so they can
 * disagree only with a datastore on another host; on Kubernetes, with pods
 * on different nodes.
 */

// A clock OneUptime Health reads beside its own.
export enum ClockSource {
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  QueueValkey = "queue-valkey",
}

// Each as a finding names it.
export const CLOCK_SOURCE_NAMES: Readonly<Record<ClockSource, string>> = {
  [ClockSource.Postgres]: "PostgreSQL",
  [ClockSource.Clickhouse]: "ClickHouse",
  [ClockSource.Valkey]: "Valkey",
  [ClockSource.QueueValkey]: "Queue Valkey",
};

// One datastore's clock against the app's.
export interface ClockReading {
  source: ClockSource;
  /*
   * The datastore's clock less the app's, at the same moment: negative when
   * the app's is ahead.
   */
  offsetMs: number;
  // How long the read took: the offset is right to within half of it.
  roundTripMs: number;
}

// Clocks further apart than this are worth a look; than the other, something to fix.
export const CLOCK_SKEW_WARN_MS: number = 2 * 1000;
export const CLOCK_SKEW_FIX_MS: number = 30 * 1000;

/*
 * A read given up after this: one slower would say too little (it is right
 * only to within half of it), and Health does not wait longer for it.
 */
export const CLOCK_READ_TIMEOUT_MS: number = 1000;

// The pair furthest apart, past CLOCK_SKEW_WARN_MS.
export interface ClockSkewVerdict {
  source: ClockSource;
  // How far apart the reading proves they are: its offset less half its round trip.
  skewMs: number;
  // The app's clock is ahead of the datastore's (else behind it).
  isAppAhead: boolean;
  isFix: boolean;
}

// How far apart, in the unit a reader takes it in: seconds under a minute.
export type ClockSkewUnit = "second" | ProbeBehindByUnit;

export interface ClockSkewAmount {
  unit: ClockSkewUnit;
  count: number;
}

/*
 * The finding's words when the app's clock is behind the datastore's; the
 * catalogue's (INSTALLATION_HEALTH_WORDS) say it is ahead.
 */
export const CLOCK_SKEW_BEHIND_WORDS: string = translationKey(
  "The clock of the OneUptime app that checked is {{amount}} behind {{datastore}}'s. OneUptime compares the times both write, so monitors and probes can look late or offline, and charts and monitors can miss data.",
);

// How far apart, under a minute.
export const CLOCK_SKEW_SECONDS: Readonly<{ one: string; other: string }> = {
  one: translationKey("{{count}} second"),
  other: translationKey("{{count}} seconds"),
};

const isReading: (value: unknown) => value is ClockReading = (
  value: unknown,
): value is ClockReading => {
  const row: Record<string, unknown> | null =
    value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null;

  return Boolean(
    row &&
      (Object.values(ClockSource) as Array<unknown>).includes(row["source"]) &&
      typeof row["offsetMs"] === "number" &&
      Number.isFinite(row["offsetMs"]) &&
      typeof row["roundTripMs"] === "number" &&
      Number.isFinite(row["roundTripMs"]) &&
      row["roundTripMs"] >= 0,
  );
};

export default class ClockSkewUtil {
  // How far apart a reading proves the two clocks are: never less than 0.
  public static getProvenSkewMs(reading: ClockReading): number {
    return Math.max(0, Math.abs(reading.offsetMs) - reading.roundTripMs / 2);
  }

  // The pair furthest apart past CLOCK_SKEW_WARN_MS, or null when every pair agrees.
  public static getVerdict(
    readings: ReadonlyArray<ClockReading>,
  ): ClockSkewVerdict | null {
    let worst: ClockSkewVerdict | null = null;

    for (const reading of readings) {
      if (!isReading(reading)) {
        continue;
      }

      const skewMs: number = ClockSkewUtil.getProvenSkewMs(reading);

      if (skewMs > CLOCK_SKEW_WARN_MS && (!worst || skewMs > worst.skewMs)) {
        worst = {
          source: reading.source,
          skewMs: skewMs,
          isAppAhead: reading.offsetMs < 0,
          isFix: skewMs > CLOCK_SKEW_FIX_MS,
        };
      }
    }

    return worst;
  }

  /*
   * How far apart, as a finding says it: the nearest whole second under a
   * minute, then whole minutes, hours or days.
   */
  public static getAmount(skewMs: number): ClockSkewAmount {
    if (skewMs < 59.5 * 1000) {
      return { unit: "second", count: Math.max(1, Math.round(skewMs / 1000)) };
    }

    return ProbeBehindUtil.getBehindByAmount(skewMs);
  }

  // Readings as a reader or the support bundle wrote them, read strictly.
  public static parseReadings(value: unknown): Array<ClockReading> | null {
    if (!Array.isArray(value)) {
      return null;
    }

    return value
      .filter(isReading)
      .map((reading: ClockReading): ClockReading => {
        return {
          source: reading.source,
          offsetMs: reading.offsetMs,
          roundTripMs: reading.roundTripMs,
        };
      });
  }
}
