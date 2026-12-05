import VersionUtil, { ParsedVersion } from "../../Utils/VersionUtil";

/*
 * THE IMAGE A ONEUPTIME TELLS PEOPLE TO RUN A CUSTOM PROBE FROM (#12960).
 *
 * A probe runs the release of the image it was started from. Every way to
 * start one - the command on a probe's page and in the Add a probe dialog,
 * the docs' Docker, Docker Compose and Kubernetes tabs, and install.sh -
 * starts the release the OneUptime it reports to runs: a probe as old as its
 * server runs every check that server hands it. `oneuptime/probe:release` is
 * the newest release, which a self-hosted OneUptime that has not upgraded yet
 * is older than: a probe started from it ran ahead of its server, and nothing
 * said so.
 *
 * A release's images are tagged with its version as the VERSION file writes
 * it ("18.3.0", never "v18.3.0"). A OneUptime that runs no release - a
 * development build (1.0.0), a test or pre-release build, or one that knows
 * no version of its own - names the newest release instead, as install.sh
 * does when /api/version names none.
 *
 * Pure: the Dashboard, the docs and their tests read the same rules.
 */

export const PROBE_IMAGE_REPOSITORY: string = "oneuptime/probe";

// The tag of the newest release, which every release also carries.
export const PROBE_NEWEST_RELEASE_TAG: string = "release";

// The version every development build reports, which names no release.
const DEVELOPMENT_VERSION: string = "1.0.0";

export default class ProbeImage {
  /*
   * The tag of the image of the release a OneUptime runs: "18.3.0" for
   * APP_VERSION 18.3.0 or v18.3.0, and "release" when it runs no release.
   */
  public static getTag(serverVersion: unknown): string {
    const version: ParsedVersion | null = VersionUtil.parse(serverVersion);

    if (!version || version.prerelease) {
      return PROBE_NEWEST_RELEASE_TAG;
    }

    const release: string = `${version.major}.${version.minor}.${version.patch}`;

    return release === DEVELOPMENT_VERSION ? PROBE_NEWEST_RELEASE_TAG : release;
  }

  // "oneuptime/probe:18.3.0": the image a probe of that OneUptime starts from.
  public static getImage(serverVersion: unknown): string {
    return `${PROBE_IMAGE_REPOSITORY}:${ProbeImage.getTag(serverVersion)}`;
  }

  /*
   * Whether a OneUptime runs a release a probe can be started from: false
   * for a development, test or pre-release build, or no version at all.
   */
  public static isRelease(serverVersion: unknown): boolean {
    return ProbeImage.getTag(serverVersion) !== PROBE_NEWEST_RELEASE_TAG;
  }
}
