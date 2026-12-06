/*
 * THE RELEASE CHANNEL AN INSTALLATION FOLLOWS (#12895).
 *
 *   - release: every release, as soon as it is out. The default, and what
 *     OneUptime Cloud runs.
 *   - stable: the newest release that has been out a week with no fix
 *     release (Scripts/Release/StableChannel.js promotes it once a day, and
 *     puts STABLE_RELEASE_LABEL on top of its notes on GitHub).
 *
 * A Docker Compose install follows the channel its APP_TAG names - stable
 * or enterprise-stable, and its npm run update follows the stable branch -
 * and a Kubernetes install the one updateCheck.channel names, with the
 * chart of the newest stable release. Both reach the server as
 * UPDATE_CHANNEL. A pinned version (APP_TAG=18.2.1) is on no channel, and
 * the update check offers it the newest release, as it always did.
 *
 * The daily update check reads the newest release of the channel the
 * server follows, and keeps which channel it read it for: an answer read
 * for the other channel - the channel changed since - is no answer, and
 * is read again.
 *
 * Pure: the server, the browser and the tests share it.
 */

export enum ReleaseChannel {
  Release = "release",
  Stable = "stable",
}

// What Scripts/Release/StableChannel.js puts on top of a stable release's notes.
export const STABLE_RELEASE_LABEL: string = "<!-- oneuptime:stable-channel -->";

const ENTERPRISE_PREFIX: string = "enterprise-";

export default class ReleaseChannelUtil {
  /*
   * The channel a setting names: UPDATE_CHANNEL, which Docker Compose sets
   * to APP_TAG. "stable" and "enterprise-stable" are the stable channel's;
   * anything else - release, enterprise-release, a version, nothing - the
   * release channel's.
   */
  public static fromSetting(value: unknown): ReleaseChannel {
    const text: string =
      typeof value === "string" ? value.trim().toLowerCase() : "";
    const tag: string = text.startsWith(ENTERPRISE_PREFIX)
      ? text.substring(ENTERPRISE_PREFIX.length)
      : text;

    return tag === ReleaseChannel.Stable
      ? ReleaseChannel.Stable
      : ReleaseChannel.Release;
  }

  /*
   * The channel the update check follows: the one the setting names on a
   * self-hosted installation. OneUptime Cloud, which is not told to upgrade
   * itself, reads the newest release, which its Enterprise licenses page
   * compares customers' instances against.
   */
  public static getFollowed(data: {
    setting: unknown;
    isSelfHosted: boolean;
  }): ReleaseChannel {
    return data.isSelfHosted && data.setting === ReleaseChannel.Stable
      ? ReleaseChannel.Stable
      : ReleaseChannel.Release;
  }

  /*
   * A channel as stored, or the release channel for none: what the update
   * check read before it kept a channel was the newest release.
   */
  public static fromStored(value: unknown): ReleaseChannel {
    return value === ReleaseChannel.Stable
      ? ReleaseChannel.Stable
      : ReleaseChannel.Release;
  }

  // Whether a release's notes carry the stable channel's label.
  public static isStableRelease(notes: unknown): boolean {
    return typeof notes === "string" && notes.includes(STABLE_RELEASE_LABEL);
  }

  /*
   * The newest release as stored, when it was read for the channel the
   * server follows now; null when it was read for the other one.
   */
  public static getLatestVersion(data: {
    followed: ReleaseChannel;
    storedChannel: unknown;
    storedVersion: string | null | undefined;
  }): string | null {
    if (ReleaseChannelUtil.fromStored(data.storedChannel) !== data.followed) {
      return null;
    }

    return data.storedVersion || null;
  }
}
