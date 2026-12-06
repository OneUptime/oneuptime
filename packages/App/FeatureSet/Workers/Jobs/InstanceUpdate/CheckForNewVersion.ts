import RunCron from "../../Utils/Cron";
import { runWithInstanceHealthLease } from "../InstanceHealth/InstanceHealthLock";
import { notifyOwnersOfSecurityAdvisories } from "./SecurityAdvisoryNotification";
import { EVERY_DAY, EVERY_THREE_HOURS } from "Common/Utils/CronTime";
import {
  AppVersion,
  DisableUpdateCheck,
  IsBillingEnabled,
  IsDevelopment,
  LatestReleaseCheckUrl,
  SecurityAdvisoriesCheckUrl,
  UpdateChannel,
} from "Common/Server/EnvironmentConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import GitHubUpdateCheck, {
  LatestRelease,
  UpdateCheckResult,
} from "Common/Server/Utils/UpdateCheck/GitHubUpdateCheck";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import URL from "Common/Types/API/URL";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import PartialEntity from "Common/Types/Database/PartialEntity";
import SecurityAdvisoryUtil, {
  SecurityAdvisory,
} from "Common/Types/UpdateCheck/SecurityAdvisory";
import NewerReleasesUtil, {
  NewerReleases,
} from "Common/Types/UpdateCheck/NewerReleases";
import ReleaseChannelUtil, {
  ReleaseChannel,
} from "Common/Types/UpdateCheck/ReleaseChannel";
import UpdateCheckFailure from "Common/Types/UpdateCheck/UpdateCheckFailure";
import VersionUtil from "Common/Utils/VersionUtil";
import logger from "Common/Server/Utils/Logger";

/*
 * THE DAILY UPDATE CHECK.
 *
 * Once a day this installation asks GitHub two public questions - which
 * OneUptime release is the latest, and which security advisories OneUptime
 * has published for OneUptime/oneuptime (GitHubUpdateCheck) - and keeps the
 * answers on GlobalConfig. While a newer release is out it also reads, once
 * for each latest release, the releases above the version it runs, for the
 * breaking changes their notes list (#12885), which the update notice and
 * OneUptime Health name. Whether a newer release is out, or an advisory
 * affects the version this installation runs, is worked out from them on
 * the server (SecurityAdvisoryMatcher), so no browser ever calls GitHub and
 * nothing about the installation is sent. On the stable channel
 * (UPDATE_CHANNEL, #12895) the latest release is the newest one labelled
 * stable, and what was read for the other channel is read again. Master admins see the result in
 * the Dashboard's and the Admin Dashboard's footers and, for an advisory, a
 * notice on the Admin Dashboard's first page; the owners are emailed once
 * about each advisory that affects the version (SecurityAdvisoryNotification).
 *
 * What it never does:
 *
 *   - run when DISABLE_UPDATE_CHECK is set, for a build that reports no
 *     release version (nothing to compare), or ask about advisories or the
 *     releases in between on OneUptime Cloud (IsBillingEnabled), which is
 *     not told to upgrade itself - Cloud still reads the latest release,
 *     which its Enterprise licenses page compares customers' instances
 *     against;
 *   - ask GitHub again within MIN_HOURS_BETWEEN_CHECKS of an answer, or
 *     within MIN_MINUTES_BETWEEN_ATTEMPTS of any try, so a worker that
 *     restarts in a loop, or GitHub's 60-an-hour limit, never turns into a
 *     stream of requests;
 *   - fail, or log above debug, when GitHub cannot be reached.
 *     Air-gapped installations have no route to api.github.com. That is an
 *     expected state, not a fault, so a failed read keeps the last good
 *     answer and records why it failed, which the Admin Dashboard shows
 *     beside when the check last ran (GitHubUpdateCheck never throws);
 *   - run twice at once: two replicas share one lease, so the owners are
 *     never emailed twice about one advisory.
 */

export const UPDATE_CHECK_JOB_NAME: string =
  "InstanceUpdate:CheckForNewVersion";

/*
 * Skips asking while the stored answer is younger than this, so a restart
 * loop, a re-dispatched job or the more frequent development schedule
 * cannot turn into a stream of requests at GitHub's 60/hour unauthenticated
 * limit. It also makes runOnStartup safe: a pod that restarts ten times in an
 * hour still makes at most one call.
 */
export const MIN_HOURS_BETWEEN_CHECKS: number = 12;

/*
 * Skips asking for this long after any attempt, answered or not: an
 * installation with no route to GitHub, or one GitHub has rate limited,
 * tries again an hour later at the soonest.
 */
export const MIN_MINUTES_BETWEEN_ATTEMPTS: number = 60;

/*
 * The latest release, ten pages of releases and ten of advisories at the
 * most, a 15 second timeout each, and the emails.
 */
export const UPDATE_CHECK_TIMEOUT_IN_MS: number = 8 * 60 * 1000;

// Outlives the job, as the lease must (InstanceHealthLock).
export const UPDATE_CHECK_LEASE_TTL_IN_SECONDS: number = 10 * 60;

// Whether `lastAt` plus the wait has passed, by the one clock the job reads.
const hasPassed: (lastAt: Date | undefined | null, now: Date) => boolean = (
  lastAt: Date | undefined | null,
  now: Date,
): boolean => {
  if (!lastAt) {
    return true;
  }

  const at: Date = lastAt instanceof Date ? lastAt : new Date(lastAt);

  // A date that is not one is no reason to stop asking.
  return Number.isNaN(at.getTime()) || at.getTime() <= now.getTime();
};

export async function runUpdateCheck(): Promise<void> {
  const config: GlobalConfig | null = await GlobalConfigService.findOneById({
    id: ObjectID.getZeroObjectID(),
    select: {
      latestReleaseVersion: true,
      latestReleaseCheckedAt: true,
      latestReleaseChannel: true,
      securityAdvisories: true,
      securityAdvisoriesCheckedAt: true,
      securityAdvisoriesEmailed: true,
      updateCheckLastAttemptAt: true,
      adminNotificationEmail: true,
      newerReleases: true,
    },
    props: {
      isRoot: true,
    },
  });

  const isSelfHosted: boolean = !IsBillingEnabled;
  const now: Date = OneUptimeDate.getCurrentDate();

  // The release channel the check follows, release or stable (#12895).
  const channel: ReleaseChannel = ReleaseChannelUtil.getFollowed({
    setting: UpdateChannel,
    isSelfHosted: isSelfHosted,
  });

  // Due too when what is stored was read for the other channel.
  const isReleaseDue: boolean =
    ReleaseChannelUtil.fromStored(config?.latestReleaseChannel) !== channel ||
    hasPassed(
      config?.latestReleaseCheckedAt
        ? OneUptimeDate.addRemoveHours(
            config.latestReleaseCheckedAt,
            MIN_HOURS_BETWEEN_CHECKS,
          )
        : null,
      now,
    );

  const areAdvisoriesDue: boolean =
    isSelfHosted &&
    hasPassed(
      config?.securityAdvisoriesCheckedAt
        ? OneUptimeDate.addRemoveHours(
            config.securityAdvisoriesCheckedAt,
            MIN_HOURS_BETWEEN_CHECKS,
          )
        : null,
      now,
    );

  const mayAskAgain: boolean = hasPassed(
    config?.updateCheckLastAttemptAt
      ? OneUptimeDate.addRemoveMinutes(
          config.updateCheckLastAttemptAt,
          MIN_MINUTES_BETWEEN_ATTEMPTS,
        )
      : null,
    now,
  );

  let latestVersion: string | null = ReleaseChannelUtil.getLatestVersion({
    followed: channel,
    storedChannel: config?.latestReleaseChannel,
    storedVersion: config?.latestReleaseVersion,
  });
  let advisories: Array<SecurityAdvisory> = SecurityAdvisoryUtil.fromJSONArray(
    config?.securityAdvisories,
  );

  /*
   * Self-hosted only, as the update notice is. A mirror whose address is
   * not shaped as GitHub's has no list of releases to read.
   */
  const releasesUrl: URL | null = isSelfHosted
    ? GitHubUpdateCheck.getReleasesUrl(LatestReleaseCheckUrl)
    : null;

  /*
   * Due when what is stored was read for another range: nothing yet, a
   * rollback, a newer latest release, or a read that failed after the
   * latest release had answered.
   */
  const areReleasesDue: boolean =
    Boolean(releasesUrl) &&
    NewerReleasesUtil.isReadDue({
      stored: config?.newerReleases,
      current: AppVersion,
      latest: latestVersion,
    });

  if ((isReleaseDue || areAdvisoriesDue || areReleasesDue) && mayAskAgain) {
    let failure: UpdateCheckFailure | null = null;

    const update: PartialEntity<GlobalConfig> = {
      updateCheckLastAttemptAt: now,
    };

    if (isReleaseDue) {
      const release: UpdateCheckResult<LatestRelease | null> =
        await GitHubUpdateCheck.fetchChannelRelease({
          channel: channel,
          latestReleaseUrl: LatestReleaseCheckUrl,
        });

      if (release.ok) {
        // Null on the stable channel until a release is labelled stable.
        latestVersion = release.value ? release.value.version : null;
        update.latestReleaseVersion = release.value
          ? release.value.version
          : (null as unknown as string);
        update.latestReleaseCheckedAt = now;

        if (release.value?.publishedAt) {
          update.latestReleasePublishedAt = release.value.publishedAt;
        } else if (!release.value) {
          update.latestReleasePublishedAt = null as unknown as Date;
        }

        // Kept wherever it is not the release channel's null.
        if (
          channel !== ReleaseChannel.Release ||
          config?.latestReleaseChannel
        ) {
          update.latestReleaseChannel = channel;
        }
      } else {
        failure = release.failure;
        logger.debug(
          `${UPDATE_CHECK_JOB_NAME}: Could not read the latest release (${release.failure}): ${release.detail}. Keeping the last one read.`,
        );
      }
    }

    /*
     * After the latest release, which says whether any lie above, and not
     * when GitHub has just failed to answer that.
     */
    if (
      releasesUrl &&
      !failure &&
      NewerReleasesUtil.isReadDue({
        stored: config?.newerReleases,
        current: AppVersion,
        latest: latestVersion,
      })
    ) {
      const newer: UpdateCheckResult<NewerReleases> =
        await GitHubUpdateCheck.fetchReleasesAbove(releasesUrl, AppVersion);

      if (newer.ok) {
        // A plain record, as the advisories below are.
        (update as Record<string, unknown>)["newerReleases"] =
          NewerReleasesUtil.toJSON(newer.value);
      } else {
        failure = newer.failure;
        logger.debug(
          `${UPDATE_CHECK_JOB_NAME}: Could not read the releases above ${AppVersion} (${newer.failure}): ${newer.detail}. Keeping the last ones read.`,
        );
      }
    } else if (
      config?.newerReleases &&
      !VersionUtil.isUpdateAvailable({
        currentVersion: AppVersion,
        latestVersion: latestVersion,
      })
    ) {
      // Up to date: no release lies above this version.
      (update as Record<string, unknown>)["newerReleases"] = null;
    }

    if (areAdvisoriesDue) {
      const published: UpdateCheckResult<Array<SecurityAdvisory>> =
        await GitHubUpdateCheck.fetchPublishedSecurityAdvisories(
          SecurityAdvisoriesCheckUrl,
        );

      if (published.ok) {
        advisories = published.value;
        /*
         * Set as a plain record: checking a JSON value against the entity's
         * deep-partial type makes TypeScript recurse without end.
         */
        (update as Record<string, unknown>)["securityAdvisories"] =
          published.value.map(SecurityAdvisoryUtil.toJSON);
        update.securityAdvisoriesCheckedAt = now;
      } else {
        failure = failure || published.failure;
        logger.debug(
          `${UPDATE_CHECK_JOB_NAME}: Could not read the published security advisories (${published.failure}): ${published.detail}. Keeping the last ones read.`,
        );
      }
    }

    update.updateCheckLastFailure = failure
      ? failure
      : (null as unknown as string);

    await GlobalConfigService.updateOneById({
      id: ObjectID.getZeroObjectID(),
      data: update,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });
  } else {
    logger.debug(`${UPDATE_CHECK_JOB_NAME}: Checked recently. Skipping.`);
  }

  if (
    VersionUtil.isUpdateAvailable({
      currentVersion: AppVersion,
      latestVersion: latestVersion,
    })
  ) {
    logger.info(
      `${UPDATE_CHECK_JOB_NAME}: OneUptime ${latestVersion} is available. This installation is running ${AppVersion}.`,
    );
  } else {
    logger.debug(
      `${UPDATE_CHECK_JOB_NAME}: This installation (${AppVersion}) is up to date. Latest release is ${latestVersion}.`,
    );
  }

  /*
   * Every run, not only one that asked GitHub: an advisory read yesterday
   * that nobody could be emailed about is tried again, and a version that
   * started since is compared against what is stored.
   */
  if (isSelfHosted) {
    await notifyOwnersOfSecurityAdvisories({
      currentVersion: AppVersion,
      latestVersion: latestVersion,
      isStableChannel: channel === ReleaseChannel.Stable,
      advisories: advisories,
      emailed: config?.securityAdvisoriesEmailed,
      adminNotificationEmail: config?.adminNotificationEmail,
    });
  }
}

export async function checkForUpdates(): Promise<void> {
  if (DisableUpdateCheck) {
    logger.debug(
      `${UPDATE_CHECK_JOB_NAME}: DISABLE_UPDATE_CHECK is set. Skipping.`,
    );
    return;
  }

  /*
   * Dev builds and images built without APP_VERSION have nothing to compare
   * against, so calling GitHub could not produce a useful answer.
   */
  if (!VersionUtil.isValid(AppVersion)) {
    logger.debug(
      `${UPDATE_CHECK_JOB_NAME}: This build reports version "${AppVersion}", which cannot be compared to a release. Skipping.`,
    );
    return;
  }

  await runWithInstanceHealthLease({
    jobName: UPDATE_CHECK_JOB_NAME,
    lockLabel: "instance-update-check",
    leaseTtlInSeconds: UPDATE_CHECK_LEASE_TTL_IN_SECONDS,
    run: runUpdateCheck,
  });
}

RunCron(
  UPDATE_CHECK_JOB_NAME,
  {
    schedule: IsDevelopment ? EVERY_THREE_HOURS : EVERY_DAY,
    /*
     * Without this a fresh install, and every install right after an upgrade,
     * would read "has not checked for updates yet" until the next 08:00 UTC.
     * The MIN_HOURS_BETWEEN_CHECKS gate above keeps it cheap.
     */
    runOnStartup: true,
    timeoutInMS: UPDATE_CHECK_TIMEOUT_IN_MS,
  },
  checkForUpdates,
);
