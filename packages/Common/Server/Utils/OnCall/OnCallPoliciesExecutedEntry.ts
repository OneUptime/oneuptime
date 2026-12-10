import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import { Purple500 } from "../../../Types/BrandColors";
import ObjectID from "../../../Types/ObjectID";
import { mdText } from "../../../Utils/Markdown/FeedMarkdown";
import AlertEpisodeFeedService from "../../Services/AlertEpisodeFeedService";
import IncidentEpisodeFeedService from "../../Services/IncidentEpisodeFeedService";
import QueryHelper from "../../Types/Database/QueryHelper";
import { OnCallRulePagingHold } from "./OnCallRulePagingHold";

/*
 * The episode whose create ran its on-call policies, by the id its own feed
 * is kept under.
 */
export type OnCallPoliciesExecutedRecord =
  | { alertEpisodeId: ObjectID }
  | { incidentEpisodeId: ObjectID };

/*
 * The entry's heading: what a later run of the episode's paging step looks
 * for in its feed, so that the entry is written once however often that
 * step runs (hasFeedItem, #13595).
 */
export const ON_CALL_POLICIES_EXECUTED_FEED_TITLE: string =
  "On-Call Policy Executed";

/*
 * WHAT A NEW EPISODE'S FEED SAYS OF THE ON-CALL POLICIES ITS CREATE RAN: one
 * entry naming them, each held until working hours said so after its name -
 * it is not paging yet:
 *
 *   #### On-Call Policy Executed
 *
 *   The following on-call policies have been executed for this episode:
 *
 *   - Primary
 *   - Database: not paging yet. Waiting for working hours. Paging starts ...
 *
 * The episode's paging step claims the start of its on-call policies before
 * it pages them (OnCallPoliciesStart), and writes the entry after: its
 * follow-up job runs that step again when a run of it stops or fails. A run
 * that finds the start claimed pages only the policies that have not run,
 * and comes after one that may have paged and stopped - or failed to write
 * the entry - before the entry was in. So it asks the feed whether the entry
 * is in (hasFeedItem) before it writes it, and a write that fails throws,
 * failing the step (#13595).
 */
export default class OnCallPoliciesExecutedEntry {
  /*
   * Writes the entry to the episode's own feed, naming `policies` in their
   * order, a policy `holds` holds until working hours with its waiting
   * message: an on-call entry, not posted to Slack or Microsoft Teams - the
   * pages' own messages go there. Throws when the entry could not be
   * written, rather than going on without it: the episode's paging step
   * fails with it, and its follow-up job runs that step again.
   */
  public static async createFeedItem(data: {
    record: OnCallPoliciesExecutedRecord;
    projectId: ObjectID;
    // The policies, as the episode lists them: their ids and names are read.
    policies: Array<OnCallDutyPolicy>;
    // The holds of the policies its on-call rules hold, by policy id.
    holds: Map<string, OnCallRulePagingHold>;
  }): Promise<void> {
    const record: OnCallPoliciesExecutedRecord = data.record;

    const feedInfoInMarkdown: string = this.getMarkdown({
      policies: data.policies,
      holds: data.holds,
    });

    if ("alertEpisodeId" in record) {
      await AlertEpisodeFeedService.createAlertEpisodeFeedItem({
        alertEpisodeId: record.alertEpisodeId,
        projectId: data.projectId,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.OnCallPolicy,
        displayColor: Purple500,
        feedInfoInMarkdown: feedInfoInMarkdown,
        throwIfNotWritten: true,
      });
      return;
    }

    await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
      incidentEpisodeId: record.incidentEpisodeId,
      projectId: data.projectId,
      incidentEpisodeFeedEventType: IncidentEpisodeFeedEventType.OnCallPolicy,
      displayColor: Purple500,
      feedInfoInMarkdown: feedInfoInMarkdown,
      throwIfNotWritten: true,
    });
  }

  /*
   * Whether the episode's feed has the entry already: asked by a run of its
   * paging step that finds the start of its on-call policies claimed by an
   * earlier run (OnCallPoliciesStart), which may have stopped - or failed to
   * write the entry - after its pages (#13595). Its own on-call entries are
   * read, by the words of the heading the entry opens with, as OneUptime.
   * Throws on a failed read: the follow-up job runs the step again.
   */
  public static async hasFeedItem(data: {
    record: OnCallPoliciesExecutedRecord;
    projectId: ObjectID;
  }): Promise<boolean> {
    const record: OnCallPoliciesExecutedRecord = data.record;

    if ("alertEpisodeId" in record) {
      return Boolean(
        await AlertEpisodeFeedService.findOneBy({
          query: {
            alertEpisodeId: record.alertEpisodeId,
            projectId: data.projectId,
            alertEpisodeFeedEventType: AlertEpisodeFeedEventType.OnCallPolicy,
            feedInfoInMarkdown: QueryHelper.search(
              ON_CALL_POLICIES_EXECUTED_FEED_TITLE,
            ),
          },
          select: {
            _id: true,
          },
          props: {
            isRoot: true,
          },
        }),
      );
    }

    return Boolean(
      await IncidentEpisodeFeedService.findOneBy({
        query: {
          incidentEpisodeId: record.incidentEpisodeId,
          projectId: data.projectId,
          incidentEpisodeFeedEventType:
            IncidentEpisodeFeedEventType.OnCallPolicy,
          feedInfoInMarkdown: QueryHelper.search(
            ON_CALL_POLICIES_EXECUTED_FEED_TITLE,
          ),
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      }),
    );
  }

  /*
   * The entry, naming `policies` in their order. Policy names and waiting
   * messages are plain text, placed as text (mdText), so a name cannot turn
   * into a link, an image or formatting.
   */
  public static getMarkdown(data: {
    policies: Array<OnCallDutyPolicy>;
    holds: Map<string, OnCallRulePagingHold>;
  }): string {
    const policyLines: Array<{ name: string; waitingMessage?: string }> =
      data.policies.map((policy: OnCallDutyPolicy) => {
        const hold: OnCallRulePagingHold | undefined = data.holds.get(
          new ObjectID(policy._id as string).toString(),
        );

        return {
          name: policy.name || "Unnamed Policy",
          ...(hold ? { waitingMessage: hold.waitingStatusMessage } : {}),
        };
      });

    let feedInfoInMarkdown: string =
      mdText`#### ${ON_CALL_POLICIES_EXECUTED_FEED_TITLE}\n\n`.toString();
    feedInfoInMarkdown += mdText`The following on-call ${policyLines.length === 1 ? "policy has" : "policies have"} been executed for this episode:\n\n`;

    for (const policyLine of policyLines) {
      feedInfoInMarkdown += policyLine.waitingMessage
        ? mdText`- ${policyLine.name}: not paging yet. ${policyLine.waitingMessage}\n`
        : mdText`- ${policyLine.name}\n`;
    }

    return feedInfoInMarkdown;
  }
}
