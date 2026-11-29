import DataSecurityIssuePullRequest from "../../../Models/DatabaseModels/DataSecurityIssuePullRequest";
import { LINKED_FIX_SHOWN_PRODUCTION_COLUMNS } from "../../../Types/DataSecurity/DataSecurityIssuePullRequestLink";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import DataSecurityIssuePullRequestService from "../../Services/DataSecurityIssuePullRequestService";
import logger from "../Logger";

/*
 * A PULL REQUEST LINKED TO A DATA SECURITY ISSUE, SHOWN AS IT CHANGES
 * (#11290).
 *
 * The issue's How to Fix card lists the pull requests people linked as its
 * fix and keeps them current from their live updates
 * (IssueLinkedPullRequests). A link is made and taken off through its
 * service, which announces both. What OneUptime finds of it afterwards is
 * written without the hooks a person's change runs, since it is
 * OneUptime's to write, and nothing told the page: a colleague's merge or
 * deploy showed only after a reload. So those writes are announced here:
 *
 *   - the follower's (its merge or its close), as soon as it is written:
 *     LinkedPullRequestFollower calls the kind's announce;
 *   - a production check's (its deploy, its verdict), once the check is
 *     done (FixProductionVerifier.verifyFix), not at each write: a check
 *     that proves the fix resolves the issue after it writes the verdict
 *     (TelemetryLeakFixWatch.markFixed), and the page, which reads the
 *     issue again when a link's verdict moves, must find it resolved.
 *
 * An announcement is the service's own live update, so it reaches only
 * the people whose read finds the link, those who may read its issue
 * (RealtimeAudience), and names nothing but the link: the page reads it
 * again, as its reader.
 */

// What a production check writes that the issue's page shows: all of it but the baseline.
export { LINKED_FIX_SHOWN_PRODUCTION_COLUMNS };

// A link, as an announcement names it.
export interface AnnouncedLink {
  id?: ObjectID | null | undefined;
  projectId?: ObjectID | undefined;
}

export default class DataSecurityLinkedFixLive {
  /*
   * The links a check wrote something the page shows of and has not
   * announced yet, by the row the check holds: it is announced once, when
   * the check that holds it is done.
   */
  private static writtenByCheck: WeakSet<DataSecurityIssuePullRequest> =
    new WeakSet<DataSecurityIssuePullRequest>();

  // A check wrote these columns of the link: announced when it is done, if the page shows one.
  public static noteProductionWrite(data: {
    fix: DataSecurityIssuePullRequest;
    columns: ReadonlyArray<string>;
  }): void {
    if (
      data.columns.some((column: string): boolean => {
        return LINKED_FIX_SHOWN_PRODUCTION_COLUMNS.includes(column);
      })
    ) {
      this.writtenByCheck.add(data.fix);
    }
  }

  // Whether a check wrote something of the link the page shows, not announced yet.
  public static isWaitingToAnnounce(
    fix: DataSecurityIssuePullRequest,
  ): boolean {
    return this.writtenByCheck.has(fix);
  }

  // The check holding the link is done: what it wrote is announced, once.
  public static async announceIfWritten(
    fix: DataSecurityIssuePullRequest,
  ): Promise<void> {
    if (!this.writtenByCheck.has(fix)) {
      return;
    }

    this.writtenByCheck.delete(fix);
    await this.announce(fix);
  }

  /*
   * Tells the pages open on the link's issue that it changed. Never
   * throws: the change is written either way, and a page reads it at its
   * next read.
   */
  public static async announce(link: AnnouncedLink): Promise<void> {
    if (!link.id || !link.projectId) {
      return;
    }

    try {
      await DataSecurityIssuePullRequestService.onTriggerRealtime(
        link.id,
        link.projectId,
        ModelEventType.Update,
      );
    } catch (error) {
      logger.debug(
        `DataSecurityLinkedFixLive: could not announce a change of linked pull request ${link.id.toString()}; the issue's page reads it at its next read: ${String(error)}`,
      );
    }
  }
}
