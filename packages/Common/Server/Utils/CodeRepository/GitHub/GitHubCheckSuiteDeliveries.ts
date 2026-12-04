import GlobalCache from "../../../Infrastructure/GlobalCache";
import OneUptimeDate from "../../../../Types/Date";
import logger from "../../Logger";
import { PULL_REQUEST_DELIVERIES_REMEMBERED_DAYS } from "./GitHubPullRequestDeliveries";

/*
 * WHETHER GITHUB'S CHECK SUITE WEBHOOK REACHES THIS SERVER, BY INSTALLATION
 * (#12612).
 *
 * AIAgent:SyncPullRequestStates read an open pull request of OneUptime's AI
 * agent whose CI was running on every run, for up to six hours, for want of
 * word that its CI finished. GitHub's check suite webhook is that word
 * (GitHubFixPullRequestEvents): where it arrives, running CI is read when a
 * check suite on it completes, and not on every run. It arrives only from a
 * GitHub App subscribed to Check suite events, which takes the Checks
 * permission, on a server GitHub can reach. So a completed check suite's
 * delivery from an installation is remembered for 30 days, as a pull
 * request delivery is (GitHubPullRequestDeliveries), and running CI on an
 * installation none came from is read on every run, as before. Without the
 * cache (Valkey), none is remembered: every run.
 */

const NAMESPACE: string = "github-check-suite-deliveries";

export default class GitHubCheckSuiteDeliveries {
  // A completed check suite's delivery came from this installation, now.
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
        `Could not remember a check suite delivery from GitHub App installation ${installationId}: ${error}`,
      );
    }
  }

  // Whether one came from it in the last 30 days.
  public static async hasReceived(installationId: string): Promise<boolean> {
    try {
      return Boolean(await GlobalCache.getString(NAMESPACE, installationId));
    } catch (error) {
      logger.debug(
        `Could not tell whether GitHub App installation ${installationId} delivers check suite events: ${error}`,
      );
      return false;
    }
  }
}
