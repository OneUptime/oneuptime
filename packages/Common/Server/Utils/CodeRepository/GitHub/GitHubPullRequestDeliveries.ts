import GlobalCache from "../../../Infrastructure/GlobalCache";
import OneUptimeDate from "../../../../Types/Date";
import logger from "../../Logger";

/*
 * WHETHER GITHUB'S PULL REQUEST WEBHOOK REACHES THIS SERVER, BY INSTALLATION
 * (#12368).
 *
 * AIAgent:SyncPullRequestStates reads an open pull request of OneUptime's AI
 * agent from GitHub once a day, because the pull request webhook says when
 * one merges, closes or gets new commits (GitHubFixPullRequestEvents). That
 * holds only where the webhook arrives: a GitHub App not subscribed to Pull
 * request events sends none, and GitHub cannot deliver to a server it has
 * no route to. So a pull request delivery from an installation is
 * remembered for 30 days, and the sweep reads the pull requests of an
 * installation none came from on every run, as it always did. Without the
 * cache (Valkey), none is remembered: every run, as before.
 */

const NAMESPACE: string = "github-pull-request-deliveries";

/*
 * Long, so that a pull request left open in a quiet repository is not read
 * every run again for want of other pull request activity.
 */
export const PULL_REQUEST_DELIVERIES_REMEMBERED_DAYS: number = 30;

/*
 * When an open pull request on GitHub read now is read again, where its
 * installation's pull request deliveries arrive: a day later, as its webhook
 * says when it merges, closes or gets new commits. Five minutes short of the
 * day, so the run a day later, at the same time of day, finds it due.
 */
export const GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES: number = 24 * 60 - 5;

export default class GitHubPullRequestDeliveries {
  // A pull request delivery came from this installation, now.
  public static async markReceived(installationId: string): Promise<void> {
    try {
      await GlobalCache.setString(
        NAMESPACE,
        installationId,
        OneUptimeDate.getCurrentDate().toISOString(),
        {
          expiresInSeconds: OneUptimeDate.getSecondsInDays(
            PULL_REQUEST_DELIVERIES_REMEMBERED_DAYS,
          ),
        },
      );
    } catch (error) {
      logger.debug(
        `Could not remember a pull request delivery from GitHub App installation ${installationId}: ${error}`,
      );
    }
  }

  // Whether one came from it in the last 30 days.
  public static async hasReceived(installationId: string): Promise<boolean> {
    try {
      return Boolean(await GlobalCache.getString(NAMESPACE, installationId));
    } catch (error) {
      logger.debug(
        `Could not tell whether GitHub App installation ${installationId} delivers pull request events: ${error}`,
      );
      return false;
    }
  }
}
