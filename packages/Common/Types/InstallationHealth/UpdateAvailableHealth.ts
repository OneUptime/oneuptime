import { translationKey } from "../Translator";
import { ReleaseBreakingChanges } from "../UpdateCheck/NewerReleases";
import UpdateStatusUtil, { UpdateStatus } from "../UpdateCheck/UpdateStatus";

/*
 * A NEWER RELEASE, AS ONEUPTIME HEALTH SAYS IT (#12885).
 *
 * OneUptime ships several releases a week, and a minor release can carry a
 * breaking change as well as a major one (RELEASING.md): each release's
 * notes list them under "Breaking changes", and each title says what
 * anyone who upgrades must do. The daily update check reads the releases
 * between the version this server runs and the latest
 * (Types/UpdateCheck/NewerReleases), and the "Version" finding says how
 * much the update matters:
 *
 *   - info, when none of the releases in between lists a breaking change,
 *     no published security advisory affects this version, and the first
 *     of them came out UPDATE_BEHIND_DAYS days ago at most. Worth knowing,
 *     never a warning: the overall status stays all right;
 *   - warn, naming each breaking change, newest release first, when the
 *     releases in between list any;
 *   - warn when a published security advisory affects this version, or
 *     when a newer release has been out for more than UPDATE_BEHIND_DAYS
 *     days;
 *   - warn, as before, when what lies in between is not known: the update
 *     check is off or has not read the releases yet, or GitHub would not
 *     list them.
 *
 * Pure, with no Node or browser APIs.
 */

// What lies between the running release and the latest, for the finding.
export interface InstallationHealthUpdate {
  // The releases in between that list a breaking change, newest first.
  breakingChanges: Array<ReleaseBreakingChanges>;
  // How many in all.
  breakingChangeCount: number;
  // Whether every release in between was read, so none listed means none.
  areBreakingChangesKnown: boolean;
  // A published security advisory affects the version this server runs.
  isSecurityUpdate: boolean;
  /*
   * When a newer release came out (ISO): the first above this version,
   * else the latest. Null when neither is known.
   */
  newerSince: string | null;
  // Whole days since then, as the reader counted them; null with no date.
  daysBehind: number | null;
}

// Behind by more than this many days, an update is worth a warning: the words say 30.
export const UPDATE_BEHIND_DAYS: number = 30;

// The most breaking changes a finding lists; its words count them all.
export const MAX_UPDATE_DETAILS: number = 30;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// Why the version's finding is what it is.
export enum UpdateAvailableReason {
  // Nothing in between to read first: info.
  Routine = "routine",
  BreakingChanges = "breaking-changes",
  SecurityAdvisory = "security-advisory",
  Behind = "behind",
  // Nothing known about what lies in between: a warning, as before.
  Unknown = "unknown",
}

// The finding's words, by reason; Unknown keeps the catalogue's.
export const INSTALLATION_HEALTH_UPDATE_WORDS: Readonly<{
  routine: string;
  breakingChanges: string;
  securityAdvisory: string;
  securityAdvisoryAndBreakingChanges: string;
  behind: string;
}> = {
  routine: translationKey(
    "This server runs OneUptime {{current}}. {{latest}} is out, and no release in between lists a breaking change.",
  ),
  breakingChanges: translationKey(
    "This server runs OneUptime {{current}}. {{latest}} is out, with {{changes}} in between. Read them before you update.",
  ),
  securityAdvisory: translationKey(
    "A published security advisory affects OneUptime {{current}}, which this server runs. {{latest}} is out.",
  ),
  securityAdvisoryAndBreakingChanges: translationKey(
    "A published security advisory affects OneUptime {{current}}, which this server runs. {{latest}} is out, with {{changes}} in between. Read them before you update.",
  ),
  behind: translationKey(
    "This server runs OneUptime {{current}}, more than 30 days behind: a newer release came out on {{time}}. {{latest}} is the latest.",
  ),
};

// The count in the words: "3 breaking changes".
export const INSTALLATION_HEALTH_BREAKING_CHANGES: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} breaking change"),
  other: translationKey("{{count}} breaking changes"),
};

export default class UpdateAvailableHealthUtil {
  /*
   * What the update status says lies in between, at `now`; null when there
   * is no update to take - or the check is off, or this is OneUptime Cloud,
   * where the status says none.
   */
  public static fromUpdateStatus(
    status: UpdateStatus | null,
    now: Date,
  ): InstallationHealthUpdate | null {
    if (!status || !status.isUpdateAvailable) {
      return null;
    }

    const newerSince: string | null =
      status.newerReleaseSince || status.latestVersionPublishedAt || null;
    const since: number = newerSince ? Date.parse(newerSince) : NaN;

    return {
      breakingChanges: status.breakingChanges,
      breakingChangeCount: status.breakingChangeCount,
      areBreakingChangesKnown: status.areBreakingChangesKnown,
      isSecurityUpdate: UpdateStatusUtil.isSecurityState(status.state),
      newerSince: Number.isNaN(since) ? null : newerSince,
      daysBehind: Number.isNaN(since)
        ? null
        : Math.max(0, Math.floor((now.getTime() - since) / DAY_IN_MS)),
    };
  }

  /*
   * Why the finding is what it is: a security advisory first, then the
   * breaking changes, then how long this server is behind. Left out
   * (a reader that does not read it), nothing is known.
   */
  public static getReason(
    update: InstallationHealthUpdate | null | undefined,
  ): UpdateAvailableReason {
    if (!update) {
      return UpdateAvailableReason.Unknown;
    }

    if (update.isSecurityUpdate) {
      return UpdateAvailableReason.SecurityAdvisory;
    }

    if (update.breakingChangeCount > 0) {
      return UpdateAvailableReason.BreakingChanges;
    }

    if (update.daysBehind !== null && update.daysBehind > UPDATE_BEHIND_DAYS) {
      return UpdateAvailableReason.Behind;
    }

    return update.areBreakingChangesKnown
      ? UpdateAvailableReason.Routine
      : UpdateAvailableReason.Unknown;
  }

  /*
   * The breaking changes, one line each, newest release first, under the
   * finding: "18.4.0: Helm: ...". Release notes' own words, never
   * translated. At most MAX_UPDATE_DETAILS.
   */
  public static getDetails(
    update: InstallationHealthUpdate | null | undefined,
  ): Array<string> {
    const lines: Array<string> = [];

    for (const release of update?.breakingChanges || []) {
      for (const change of release.breakingChanges) {
        if (lines.length >= MAX_UPDATE_DETAILS) {
          return lines;
        }

        lines.push(`${release.version}: ${change}`);
      }
    }

    return lines;
  }
}
