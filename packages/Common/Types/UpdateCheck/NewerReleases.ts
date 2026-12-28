import { JSONObject } from "../JSON";
import VersionUtil from "../../Utils/VersionUtil";
import SecurityAdvisoryUtil from "./SecurityAdvisory";
import {
  MAX_BREAKING_CHANGE_LENGTH,
  MAX_BREAKING_CHANGES_PER_RELEASE,
} from "./ReleaseNotes";

/*
 * THE RELEASES BETWEEN THE ONE THAT RUNS AND THE LATEST (#12885).
 *
 * Breaking changes ship in minor releases as well as major ones
 * (RELEASING.md): each release's notes list them under "Breaking changes".
 * The daily update check reads the releases above the version this
 * installation runs from GitHub's list of releases
 * (GitHubUpdateCheck.fetchReleasesAbove) and keeps, for each, its version,
 * when it came out and the breaking changes its notes list
 * (GlobalConfig.newerReleases). The update status works out from them what
 * lies between the running release and the latest (getRange): the update
 * notice and OneUptime Health list those breaking changes, and a newer
 * release that has none is not worth a warning.
 *
 * What was read is kept with what it covers - the releases above `readAbove`
 * up to `newestRead`, and whether the read got all of them - so a range it
 * does not cover is said to be unknown, never empty: after a rollback to an
 * older release, before the first read, or when GitHub stopped answering
 * part way.
 *
 * Pure: the worker, the server and the tests share it.
 */

// One release above the running one.
export interface NewerRelease {
  // Canonical: "18.4.0".
  version: string;
  // ISO, or null when GitHub did not say.
  publishedAt: string | null;
  // As its notes list them (ReleaseNotesUtil), in their order.
  breakingChanges: Array<string>;
}

// What the update check stored on GlobalConfig.newerReleases.
export interface NewerReleases {
  // The version that ran when they were read: every release is above it.
  readAbove: string;
  // The newest release the read saw; null when GitHub listed none.
  newestRead: string | null;
  // Whether the read reached readAbove: false when it was cut short.
  isComplete: boolean;
  // Newest first.
  releases: Array<NewerRelease>;
}

// One release's breaking changes, for a reader.
export interface ReleaseBreakingChanges {
  version: string;
  breakingChanges: Array<string>;
}

// What lies between the running release and the latest.
export interface ReleaseRange {
  // Releases with a breaking change, newest first.
  breakingChanges: Array<ReleaseBreakingChanges>;
  // How many breaking changes there are in all.
  breakingChangeCount: number;
  /*
   * Whether every release in between was read, so an empty list means none:
   * false when nothing was read yet, when the read is older than the latest
   * release or started above the running one, or when it was cut short.
   */
  isKnown: boolean;
  // When the first release above the running one came out (ISO), when known.
  newerSince: string | null;
}

// The most releases kept: ten of GitHub's pages.
export const MAX_NEWER_RELEASES: number = 1000;

const EMPTY_RANGE: ReleaseRange = {
  breakingChanges: [],
  breakingChangeCount: 0,
  isKnown: false,
  newerSince: null,
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const compare: (left: string, right: string) => number = (
  left: string,
  right: string,
): number => {
  return VersionUtil.compare(left, right) ?? 0;
};

export default class NewerReleasesUtil {
  // A breaking change list as stored or sent, read strictly.
  public static readBreakingChanges(value: unknown): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    return value
      .filter((item: unknown): item is string => {
        return typeof item === "string" && item.trim().length > 0;
      })
      .slice(0, MAX_BREAKING_CHANGES_PER_RELEASE)
      .map((item: string): string => {
        return item.trim().substring(0, MAX_BREAKING_CHANGE_LENGTH);
      });
  }

  // What the update check stored, or null when it is not that.
  public static fromJSON(value: unknown): NewerReleases | null {
    if (!isObject(value)) {
      return null;
    }

    const readAbove: string | null = VersionUtil.canonicalize(
      value["readAbove"],
    );

    if (!readAbove || !Array.isArray(value["releases"])) {
      return null;
    }

    const seen: Set<string> = new Set<string>();
    const releases: Array<NewerRelease> = [];

    for (const item of (value["releases"] as Array<unknown>).slice(
      0,
      MAX_NEWER_RELEASES,
    )) {
      if (!isObject(item)) {
        continue;
      }

      const version: string | null = VersionUtil.canonicalize(item["version"]);

      if (!version || seen.has(version)) {
        continue;
      }

      seen.add(version);
      releases.push({
        version: version,
        publishedAt: SecurityAdvisoryUtil.parseDate(item["publishedAt"]),
        breakingChanges: NewerReleasesUtil.readBreakingChanges(
          item["breakingChanges"],
        ),
      });
    }

    releases.sort((left: NewerRelease, right: NewerRelease): number => {
      return compare(right.version, left.version);
    });

    return {
      readAbove: readAbove,
      newestRead: VersionUtil.canonicalize(value["newestRead"]),
      isComplete: value["isComplete"] === true,
      releases: releases,
    };
  }

  public static toJSON(newer: NewerReleases): JSONObject {
    return {
      readAbove: newer.readAbove,
      newestRead: newer.newestRead,
      isComplete: newer.isComplete,
      releases: newer.releases.map((release: NewerRelease): JSONObject => {
        return {
          version: release.version,
          publishedAt: release.publishedAt,
          breakingChanges: release.breakingChanges,
        };
      }),
    };
  }

  /*
   * What lies above `current`, up to `latest`, as far as `stored` says.
   * Nothing to say - no update, a version that is no release - is an empty
   * range, known.
   */
  public static getRange(data: {
    stored: unknown;
    current: unknown;
    latest: unknown;
  }): ReleaseRange {
    const current: string | null = VersionUtil.canonicalize(data.current);
    const latest: string | null = VersionUtil.canonicalize(data.latest);

    if (
      !current ||
      !latest ||
      !VersionUtil.isUpdateAvailable({
        currentVersion: current,
        latestVersion: latest,
      })
    ) {
      return { ...EMPTY_RANGE, isKnown: true };
    }

    const stored: NewerReleases | null = NewerReleasesUtil.fromJSON(
      data.stored,
    );

    if (!stored) {
      return EMPTY_RANGE;
    }

    const inRange: Array<NewerRelease> = stored.releases.filter(
      (release: NewerRelease): boolean => {
        return (
          compare(release.version, current) > 0 &&
          compare(release.version, latest) <= 0
        );
      },
    );

    const withBreakingChanges: Array<ReleaseBreakingChanges> = inRange
      .filter((release: NewerRelease): boolean => {
        return release.breakingChanges.length > 0;
      })
      .map((release: NewerRelease): ReleaseBreakingChanges => {
        return {
          version: release.version,
          breakingChanges: release.breakingChanges,
        };
      });

    const isKnown: boolean =
      stored.isComplete &&
      compare(stored.readAbove, current) <= 0 &&
      Boolean(stored.newestRead) &&
      compare(stored.newestRead as string, latest) >= 0;

    // Newest first: the oldest in range is the first one out.
    const oldest: NewerRelease | undefined = inRange[inRange.length - 1];

    return {
      breakingChanges: withBreakingChanges,
      breakingChangeCount: withBreakingChanges.reduce(
        (count: number, release: ReleaseBreakingChanges): number => {
          return count + release.breakingChanges.length;
        },
        0,
      ),
      isKnown: isKnown,
      newerSince: isKnown && oldest ? oldest.publishedAt : null,
    };
  }

  /*
   * Whether the update check is to read the releases above `current`: an
   * update is out, and what is stored was read for another range - nothing
   * yet, above a newer version than runs now (after a rollback), or before
   * `latest` came out. A read cut short is not read again until a newer
   * release is out: what it missed lies that far back, and asking again
   * would find the same.
   */
  public static isReadDue(data: {
    stored: unknown;
    current: unknown;
    latest: unknown;
  }): boolean {
    const current: string | null = VersionUtil.canonicalize(data.current);
    const latest: string | null = VersionUtil.canonicalize(data.latest);

    if (
      !current ||
      !latest ||
      !VersionUtil.isUpdateAvailable({
        currentVersion: current,
        latestVersion: latest,
      })
    ) {
      return false;
    }

    const stored: NewerReleases | null = NewerReleasesUtil.fromJSON(
      data.stored,
    );

    return (
      !stored ||
      compare(stored.readAbove, current) > 0 ||
      !stored.newestRead ||
      compare(stored.newestRead, latest) < 0
    );
  }

  // A reader's list as sent, read strictly: at most `limit` releases.
  public static readReleaseBreakingChanges(
    value: unknown,
    limit: number = MAX_NEWER_RELEASES,
  ): Array<ReleaseBreakingChanges> {
    if (!Array.isArray(value)) {
      return [];
    }

    const releases: Array<ReleaseBreakingChanges> = [];

    for (const item of value.slice(0, limit)) {
      if (!isObject(item)) {
        continue;
      }

      const version: string | null = VersionUtil.canonicalize(item["version"]);
      const breakingChanges: Array<string> =
        NewerReleasesUtil.readBreakingChanges(item["breakingChanges"]);

      if (version && breakingChanges.length > 0) {
        releases.push({ version: version, breakingChanges: breakingChanges });
      }
    }

    return releases;
  }
}
