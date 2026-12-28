import VersionUtil, { ParsedVersion } from "../../Utils/VersionUtil";
import {
  FIRST_PROBE_VERSION_WITH_ANY_REQUEST_BODY,
  FIRST_PROBE_VERSION_WITH_LDAP_ANSWER,
  FIRST_PROBE_VERSION_WITH_TOTP_CODES,
} from "./ProbeCapability";
import ProbeImage from "./ProbeImage";

/*
 * THE RELEASE A PROBE RUNS, AS THE PROBE SAYS IT (OneUptime issue #9759).
 *
 * Probe.probeVersion is a label someone may type when they create a probe
 * ("1.0.0" when nobody does): no probe ever filled it in, so OneUptime did
 * not know which release a probe ran. From FIRST_PROBE_VERSION_WITH_TOTP_CODES
 * on, a probe says it on every request it makes (probeVersion in the body,
 * beside its probeCapabilities), and OneUptime keeps what it last said in
 * Probe.reportedVersion, with the probe's liveness stamp:
 *
 *   - the release, written canonically ("17.1.0"), when the probe sent one;
 *   - what it sent, cut to MAX_REPORTED_PROBE_VERSION_LENGTH, when that is
 *     no release: a probe built without APP_VERSION says "unknown";
 *   - nothing, when a request that says what the probe can do
 *     (probeCapabilities) says no release: the probe is older than the
 *     first release that says one.
 *
 * A request that says neither (a probe checking its key as it starts)
 * leaves what is kept as it is.
 *
 * What is read from that, for the pages that show a probe's release:
 *
 *   - whether a probe has a feature that needs a release
 *     (getFeatureSupport): one-time codes, for the probe's page and the
 *     monitor forms that pick probes (getOneTimeCodes, #9759, #13123), and
 *     what a probe misses until it is updated (getMissedFeatures, #9815);
 *   - whether a probe runs an older release than the OneUptime it reports
 *     to (getReleaseStatus, #9815, #13123): the Custom Probes list and the
 *     probe's page say so, with how to update it; and whether it runs a
 *     newer one (#12960), which its page says too.
 *
 * A global probe is judged by the release it reports, just like a custom
 * probe (#13123): OneUptime updates only the probes it bundles and only
 * when their rollout succeeds, so a global probe added under Settings >
 * Global Probes or left behind by a failed rollout can run an older
 * release. When a global probe reports no release, its status is Unknown
 * (never TooOld or Outdated), so it is never falsely flagged before it
 * reports one.
 *
 * The server decides what it hands a probe from what each request declares
 * instead (ProbeCapability.TotpCodes), which needs nothing kept.
 *
 * A release is compared by its numbers alone (VersionUtil.compareReleases).
 * A test or pre-release build carries the number of the release it leads up
 * to, not of the code it was built from: main's test builds said
 * 17.0.0-test, with one-time codes in them, while the 17.0.0 release has
 * none (#9778). So such a build counts as level with that release, never
 * older; and whether it has a feature its release does not ship cannot be
 * told from its number.
 */

/*
 * The first release a probe says on every request. It came in the same
 * change as one-time codes, so a probe that has connected and says no
 * release is older than this.
 */
export const FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE: string =
  FIRST_PROBE_VERSION_WITH_TOTP_CODES;

// The longest text kept of what a probe sent as its release.
export const MAX_REPORTED_PROBE_VERSION_LENGTH: number = 100;

// What one request says of the probe's release.
export interface ProbeVersionReport {
  // Whether the request says anything of the probe's build at all.
  isReported: boolean;
  // What to keep: the release, the text sent, or nothing (see above).
  version: string | null;
}

// Whether a probe makes one-time codes, as far as OneUptime can tell.
export enum ProbeOneTimeCodes {
  // It does: a release from FIRST_PROBE_VERSION_WITH_TOTP_CODES on.
  Made = "Made",
  // It does not: it runs an older release, or is a custom probe that connected and says none.
  TooOld = "TooOld",
  /*
   * Nothing says: it never connected, is a global probe that says no
   * release, runs a build that is no release, or runs a test or
   * pre-release build of an older release.
   */
  Unknown = "Unknown",
}

/*
 * What a probe does only from some release on: what it misses until it is
 * updated. Add one when a probe feature needs a release a probe may not
 * run yet, with that release in PROBE_FEATURE_FIRST_RELEASES; the
 * Dashboard says, in the reader's words, what a probe without it cannot do
 * (Components/Probe/ProbeVersion).
 */
export enum ProbeFeature {
  // The one-time codes of one-time code (TOTP) monitor secrets (#9703).
  OneTimeCodes = "OneTimeCodes",
  /*
   * An API monitor's request body that is a JSON array, a single value or
   * text (#9737, #10736, ProbeCapability.AnyRequestBody).
   */
  AnyRequestBody = "AnyRequestBody",
  /*
   * The LDAP answer that a Port monitor of a directory server requires
   * (#14359, ProbeCapability.LdapAnswer).
   */
  LdapAnswer = "LdapAnswer",
}

// The first release of each feature.
export const PROBE_FEATURE_FIRST_RELEASES: Readonly<
  Record<ProbeFeature, string>
> = {
  [ProbeFeature.OneTimeCodes]: FIRST_PROBE_VERSION_WITH_TOTP_CODES,
  [ProbeFeature.AnyRequestBody]: FIRST_PROBE_VERSION_WITH_ANY_REQUEST_BODY,
  [ProbeFeature.LdapAnswer]: FIRST_PROBE_VERSION_WITH_LDAP_ANSWER,
};

// Whether a probe has a feature, as far as OneUptime can tell.
export enum ProbeFeatureSupport {
  // Its release, or a later one.
  Supported = "Supported",
  // An older release, or none said at all by a custom probe that has connected.
  TooOld = "TooOld",
  /*
   * Nothing says: it never connected, is a global probe that says no
   * release, runs a build that is no release, or runs a test or
   * pre-release build of an older release.
   */
  Unknown = "Unknown",
}

// Whether a probe runs an older release than the OneUptime it reports to.
export enum ProbeReleaseStatus {
  // Older: an update is due.
  Outdated = "Outdated",
  // The same release.
  UpToDate = "UpToDate",
  /*
   * A later release (#12960): a probe started from the newest image,
   * reporting to a self-hosted OneUptime that has not upgraded to it yet.
   */
  Ahead = "Ahead",
  /*
   * Nothing is said: a global probe that says no release, a probe that
   * never connected or runs a build that is no release, or a OneUptime
   * that runs a test or pre-release build, or knows no release of its own.
   */
  Unknown = "Unknown",
}

// What a page or the server reads of a probe to tell.
export interface ProbeOneTimeCodesRead {
  isGlobalProbe?: boolean | null | undefined;
  reportedVersion?: string | null | undefined;
  lastAlive?: Date | string | null | undefined;
}

// The same, with the release this OneUptime runs.
export interface ProbeReleaseRead extends ProbeOneTimeCodesRead {
  // APP_VERSION, as the server or a page knows it ("" in development).
  serverVersion: unknown;
}

export interface ProbeReleaseComparison {
  status: ProbeReleaseStatus;
  /*
   * The release this OneUptime runs, written canonically: set only when the
   * probe is older, as the release to update it to, or newer, as the
   * release to run it at.
   */
  serverRelease: string | null;
}

/*
 * How many major releases a custom probe is behind the OneUptime it reports
 * to (#9977): what its owners are told once (Types/Probe/
 * ProbeMajorReleaseNotice).
 */
export interface ProbeMajorReleaseLag {
  // How many: 1 or more.
  majorReleasesBehind: number;
  /*
   * Whether that is the least it is behind: a probe that has connected and
   * says no release is older than FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE,
   * by how much nothing says.
   */
  isAtLeast: boolean;
  // The major release of the OneUptime it reports to: 18 for 18.2.0.
  serverMajor: number;
  // That OneUptime's release, written canonically.
  serverRelease: string;
  // The probe's release, written canonically; null when it says none.
  probeRelease: string | null;
}

// The docs section that says how to update a custom probe, under the docs' root.
export const UPDATE_A_PROBE_DOCS_PATH: string =
  "/probe/custom-probe#update-a-probe";

export default class ProbeReportedVersionUtil {
  /*
   * What a probe's request body says of the release it runs. Anything that
   * is not a non-empty string is no release, and anything that is not an
   * object says nothing.
   */
  public static readFromRequest(body: unknown): ProbeVersionReport {
    if (!body || typeof body !== "object" || Array.isArray(body)) {
      return { isReported: false, version: null };
    }

    const sent: unknown = (body as Record<string, unknown>)["probeVersion"];
    const capabilities: unknown = (body as Record<string, unknown>)[
      "probeCapabilities"
    ];

    if (sent === undefined && !Array.isArray(capabilities)) {
      return { isReported: false, version: null };
    }

    if (typeof sent !== "string" || !sent.trim()) {
      return { isReported: true, version: null };
    }

    const release: string | null = VersionUtil.canonicalize(sent);

    return {
      isReported: true,
      version:
        release || sent.trim().substring(0, MAX_REPORTED_PROBE_VERSION_LENGTH),
    };
  }

  /*
   * The release a kept version names, written canonically, or null when it
   * names none: nothing kept, or a build that is no release ("unknown").
   */
  public static getRelease(reportedVersion: unknown): string | null {
    return VersionUtil.canonicalize(reportedVersion);
  }

  /*
   * Whether this probe makes one-time codes - its getFeatureSupport for
   * ProbeFeature.OneTimeCodes:
   *
   *   - a probe (custom or global) that says its release does from
   *     FIRST_PROBE_VERSION_WITH_TOTP_CODES on, its pre-releases included
   *     (17.1.0-rc.1 is built from the code 17.1.0 ships), and does not
   *     before it (#13123);
   *   - a test or pre-release build of an older release cannot be told:
   *     main's test builds said 17.0.0-test and made codes (#9778);
   *   - a probe that says a build that is no release ("unknown") cannot be
   *     told: only a probe built from that code says anything, so it is not
   *     flagged;
   *   - a custom probe that has connected and says no release at all is
   *     older than the first release that says one, the first that makes
   *     codes; a global probe that says no release cannot be told (Unknown,
   *     not TooOld);
   *   - a probe that never connected cannot be told.
   */
  public static getOneTimeCodes(
    probe: ProbeOneTimeCodesRead,
  ): ProbeOneTimeCodes {
    switch (this.getFeatureSupport(probe, ProbeFeature.OneTimeCodes)) {
      case ProbeFeatureSupport.Supported:
        return ProbeOneTimeCodes.Made;
      case ProbeFeatureSupport.TooOld:
        return ProbeOneTimeCodes.TooOld;
      default:
        return ProbeOneTimeCodes.Unknown;
    }
  }

  public static isTooOldForOneTimeCodes(probe: ProbeOneTimeCodesRead): boolean {
    return this.getOneTimeCodes(probe) === ProbeOneTimeCodes.TooOld;
  }

  /*
   * Whether this probe has a feature that needs a release, by the rules
   * getOneTimeCodes lists: its release or a later one has it, an older
   * release has not, and a test or pre-release build of an older release
   * cannot be told. A custom probe that has connected and says no release
   * lacks every feature from FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE on;
   * an older feature it may or may not have. A global probe is judged by
   * the release it reports too (#13123), and is Unknown (never TooOld)
   * when it reports none.
   */
  public static getFeatureSupport(
    probe: ProbeOneTimeCodesRead,
    feature: ProbeFeature,
  ): ProbeFeatureSupport {
    const firstRelease: string = PROBE_FEATURE_FIRST_RELEASES[feature];
    const reported: string = this.getReported(probe);

    if (reported) {
      const release: ParsedVersion | null = VersionUtil.parse(reported);
      const comparison: number | null = VersionUtil.compareReleases(
        reported,
        firstRelease,
      );

      if (!release || comparison === null) {
        return ProbeFeatureSupport.Unknown;
      }

      if (comparison >= 0) {
        return ProbeFeatureSupport.Supported;
      }

      return release.prerelease
        ? ProbeFeatureSupport.Unknown
        : ProbeFeatureSupport.TooOld;
    }

    if (probe.isGlobalProbe || !probe.lastAlive) {
      return ProbeFeatureSupport.Unknown;
    }

    return (VersionUtil.compareReleases(
      firstRelease,
      FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE,
    ) as number) >= 0
      ? ProbeFeatureSupport.TooOld
      : ProbeFeatureSupport.Unknown;
  }

  /*
   * What this probe cannot do until it is updated, in ProbeFeature's
   * order: every feature it is too old for. Nothing for a probe whose
   * release cannot be told, including a global probe that reports none.
   */
  public static getMissedFeatures(
    probe: ProbeOneTimeCodesRead,
  ): Array<ProbeFeature> {
    return Object.values(ProbeFeature).filter(
      (feature: ProbeFeature): boolean => {
        return (
          this.getFeatureSupport(probe, feature) === ProbeFeatureSupport.TooOld
        );
      },
    );
  }

  /*
   * Whether a probe runs an older release than the OneUptime it reports to
   * (#9815, #13123), compared by the release alone:
   *
   *   - nothing is flagged while this OneUptime runs a test or pre-release
   *     build, or knows no release of its own (a development build, which
   *     says no version or 1.0.0): a probe updated to the newest release
   *     might never reach it, and the sign would never go away;
   *   - a probe (custom or global) that says a release is older when that
   *     release is lower - a test or pre-release build of the server's own
   *     release is level;
   *   - a custom probe that has connected and says no release is older than
   *     the first release that says one, so older than any OneUptime from
   *     it on; a global probe that says no release cannot be told (Unknown);
   *   - a probe that never connected, or runs a build that is no release
   *     ("unknown"), cannot be told.
   *
   * A probe on a later release than the OneUptime it reports to - a
   * self-hosted server older than the image the probe was started from - is
   * Ahead (#12960): its page says so, with the release to run it at. It is
   * never Outdated, so nobody is told it is behind.
   */
  public static getReleaseStatus(
    probe: ProbeReleaseRead,
  ): ProbeReleaseComparison {
    const unknown: ProbeReleaseComparison = {
      status: ProbeReleaseStatus.Unknown,
      serverRelease: null,
    };

    const server: ParsedVersion | null = VersionUtil.parse(probe.serverVersion);

    // A development build's 1.0.0 is no release either (#12960, ProbeImage).
    if (
      !server ||
      server.prerelease ||
      !ProbeImage.isRelease(probe.serverVersion)
    ) {
      return unknown;
    }

    const serverRelease: string = `${server.major}.${server.minor}.${server.patch}`;
    const reported: string = this.getReported(probe);
    let comparison: number | null = null;

    if (reported) {
      comparison = VersionUtil.compareReleases(reported, serverRelease);
    } else if (
      !probe.isGlobalProbe &&
      probe.lastAlive &&
      (VersionUtil.compareReleases(
        FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE,
        serverRelease,
      ) as number) <= 0
    ) {
      comparison = -1;
    }

    if (comparison === null) {
      return unknown;
    }

    if (comparison < 0) {
      return { status: ProbeReleaseStatus.Outdated, serverRelease };
    }

    return comparison > 0
      ? { status: ProbeReleaseStatus.Ahead, serverRelease }
      : { status: ProbeReleaseStatus.UpToDate, serverRelease: null };
  }

  public static isOutdated(probe: ProbeReleaseRead): boolean {
    return this.getReleaseStatus(probe).status === ProbeReleaseStatus.Outdated;
  }

  /*
   * How many major releases a custom probe is behind the OneUptime it
   * reports to (#9977), or null when it is not a major release behind or
   * that cannot be told. Applies to custom probes only (global probes belong
   * to no project and are tracked by OneUptime Health's global-probe-release
   * finding instead), never while this OneUptime runs a test or pre-release
   * build or knows no release of its own, and only for a probe
   * getReleaseStatus calls Outdated, so the two never disagree:
   *
   *   - a probe that says a release is behind by the majors between them:
   *     16.4.0 is two behind 18.0.0, and 18.0.0 none behind 18.3.0 - an
   *     update within a major release is said on its page, not told;
   *   - a probe that has connected and says no release is older than
   *     FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE: at least as far behind
   *     as the newest major release older than that, so behind only a
   *     OneUptime of a later major release, by at least so many.
   */
  public static getMajorReleaseLag(
    probe: ProbeReleaseRead,
  ): ProbeMajorReleaseLag | null {
    if (probe.isGlobalProbe) {
      return null;
    }

    const comparison: ProbeReleaseComparison = this.getReleaseStatus(probe);

    if (
      comparison.status !== ProbeReleaseStatus.Outdated ||
      !comparison.serverRelease
    ) {
      return null;
    }

    const server: ParsedVersion | null = VersionUtil.parse(
      comparison.serverRelease,
    );

    if (!server) {
      return null;
    }

    const probeRelease: string | null = this.getRelease(
      this.getReported(probe),
    );
    let newestMajor: number;
    let isAtLeast: boolean = false;

    if (probeRelease) {
      newestMajor = (VersionUtil.parse(probeRelease) as ParsedVersion).major;
    } else if (!this.getReported(probe)) {
      // Older than the first release that says one: at most its major, or the one before.
      const first: ParsedVersion = VersionUtil.parse(
        FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE,
      ) as ParsedVersion;

      newestMajor =
        first.minor === 0 && first.patch === 0 ? first.major - 1 : first.major;
      isAtLeast = true;
    } else {
      return null;
    }

    const majorReleasesBehind: number = server.major - newestMajor;

    if (majorReleasesBehind < 1) {
      return null;
    }

    return {
      majorReleasesBehind,
      isAtLeast,
      serverMajor: server.major,
      serverRelease: comparison.serverRelease,
      probeRelease,
    };
  }

  /*
   * Whether a custom probe is known to run the major release of the
   * OneUptime it reports to, or a later one: what makes a probe that was
   * told it is behind one that is no longer (Types/Probe/
   * ProbeMajorReleaseNotice). False whenever that cannot be told - a
   * global probe, a test or pre-release OneUptime, a probe that says no
   * release, or a build that is none - so nothing is forgotten on a guess.
   */
  public static isOnServerMajorRelease(probe: ProbeReleaseRead): boolean {
    if (probe.isGlobalProbe) {
      return false;
    }

    const server: ParsedVersion | null = VersionUtil.parse(probe.serverVersion);
    const probeRelease: ParsedVersion | null = VersionUtil.parse(
      this.getRelease(this.getReported(probe)),
    );

    if (!server || server.prerelease || !probeRelease) {
      return false;
    }

    return probeRelease.major >= server.major;
  }

  // What the probe said, trimmed: "" when it said nothing.
  private static getReported(probe: ProbeOneTimeCodesRead): string {
    return typeof probe.reportedVersion === "string"
      ? probe.reportedVersion.trim()
      : "";
  }
}
