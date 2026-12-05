import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import StartingStageUtil, { StartingStage } from "../../../Utils/StartingStage";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OwnerRuleAssignment from "../Rules/OwnerRuleAssignment";
import GroupingRuleEpisodeAdditionsUtil, {
  GroupingRuleEpisodeAdditions,
} from "./GroupingRuleEpisodeAdditions";

/*
 * WHAT A NEW EPISODE'S FOLLOW-UP JOB KEEPS FROM ITS CREATE (#12531).
 *
 * An incident or alert episode's create queues a follow-up job
 * (RecordCreatedFollowUp), which runs the rest of its steps - its channels
 * and its "Episode Created" message - or every step, when the server that
 * made it stopped first. The episode keeps most of what those steps read.
 * What it does not keep, the job keeps: how far along it started, when its
 * feed starts, who created it, the records it was created with, the
 * owners handed over with its create, and what the grouping rule that
 * opened it adds (GroupingRuleEpisodeAdditions, #12693). Written as the
 * create queues the job (toJSON), read back by the job's steps (fromJSON).
 */

// The step names of an episode's create, shared by its two services.
export const EpisodeCreatedStep: Readonly<{
  Privacy: string;
  FirstState: string;
  MembersAdded: string;
  Owners: string;
  GroupingRuleAdditions: string;
  OwnerRules: string;
  LabelRules: string;
  Paging: string;
  Channels: string;
  CreatedFeed: string;
  MembersNotAdded: string;
  HeldMessages: string;
}> = {
  // Its first steps, where it was made (or in its job, taking them over).
  Privacy: "privacy",
  FirstState: "first state",
  MembersAdded: "members added",
  Owners: "owners",
  // A grouping rule's member roles and its entry (GroupingRuleEpisodeAdditions).
  GroupingRuleAdditions: "grouping rule additions",
  OwnerRules: "owner rules",
  LabelRules: "label rules",
  Paging: "paging",
  // The rest, in its job (or where it was made, without one).
  Channels: "channels",
  CreatedFeed: "created feed",
  MembersNotAdded: "members not added",
  HeldMessages: "held messages",
};

export interface EpisodeCreatedFollowUpContext {
  startingStage: StartingStage;
  // When its feed starts: its "Episode Created" entry is filed at it.
  feedStartsAt: Date | undefined;
  /*
   * Who created it, named on the entry for the records it was created with:
   * nobody for an API key or a workflow.
   */
  creatingUserId: ObjectID | undefined;
  // The incidents or alerts it was created with.
  memberIds: Array<ObjectID>;
  /*
   * The owners handed over with its create: picked on its form and asked
   * about before it was saved, or its grouping rule's Episode Owners.
   */
  ownerUserIds: Array<ObjectID>;
  ownerTeamIds: Array<ObjectID>;
  /*
   * Whether those owners are told they were added: OneUptime's own create's
   * ask (HandedOverOwners), never a person's form.
   */
  notifyOwners: boolean;
  // What the grouping rule that opened it adds. Null for every other create.
  groupingRuleAdditions: GroupingRuleEpisodeAdditions | null;
}

export default class EpisodeCreatedFollowUp {
  /*
   * The context of an episode's create, as its job keeps it. The owners
   * handed over with it are read from the create's misc data
   * (OwnerRuleAssignment.getOwnersPicked), and so is what its grouping rule
   * adds - OneUptime's own create's only (GroupingRuleEpisodeAdditions).
   */
  public static toJSON(data: {
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
    creatingUserId: ObjectID | undefined;
    memberIds: Array<ObjectID>;
    miscDataProps: JSONObject | undefined;
    props: DatabaseCommonInteractionProps;
  }): JSONObject {
    const picked: JSONObject = OwnerRuleAssignment.getOwnersPicked(
      data.miscDataProps,
    );
    const additions: GroupingRuleEpisodeAdditions | null =
      GroupingRuleEpisodeAdditionsUtil.fromCreate({
        miscDataProps: data.miscDataProps,
        props: data.props,
      });

    return {
      startingStage: data.startingStage,
      ...(data.feedStartsAt
        ? { feedStartsAt: data.feedStartsAt.toISOString() }
        : {}),
      ...(data.creatingUserId
        ? { creatingUserId: data.creatingUserId.toString() }
        : {}),
      memberIds: this.idsToJSON(data.memberIds),
      ownerUserIds: this.idsToJSON(picked["ownerUsers"]),
      ownerTeamIds: this.idsToJSON(picked["ownerTeams"]),
      ...(this.notifiesOwners({
        miscDataProps: data.miscDataProps,
        props: data.props,
      })
        ? { notifyOwners: true }
        : {}),
      ...(additions
        ? { groupingRuleAdditions: additions as unknown as JSONObject }
        : {}),
    };
  }

  // The context its job's steps read. Anything missing or malformed is left out.
  public static fromJSON(context: JSONObject): EpisodeCreatedFollowUpContext {
    const text: (key: string) => string = (key: string): string => {
      return typeof context[key] === "string" ? (context[key] as string) : "";
    };

    const feedStartsAt: Date | undefined = text("feedStartsAt")
      ? new Date(text("feedStartsAt"))
      : undefined;

    return {
      startingStage: StartingStageUtil.fromCarryForward({
        startingStage: text("startingStage"),
      }),
      feedStartsAt:
        feedStartsAt && !isNaN(feedStartsAt.getTime())
          ? feedStartsAt
          : undefined,
      creatingUserId: text("creatingUserId")
        ? new ObjectID(text("creatingUserId"))
        : undefined,
      memberIds: this.idsFromJSON(context["memberIds"]),
      ownerUserIds: this.idsFromJSON(context["ownerUserIds"]),
      ownerTeamIds: this.idsFromJSON(context["ownerTeamIds"]),
      notifyOwners: context["notifyOwners"] === true,
      groupingRuleAdditions: GroupingRuleEpisodeAdditionsUtil.read(
        context["groupingRuleAdditions"],
      ),
    };
  }

  /*
   * Whether a create's owners are told they were added: only when
   * OneUptime's own create asks (HandedOverOwners) - a grouping rule's
   * Episode Owners. A request's misc data is whatever its body says, and a
   * person's form never asked for it.
   */
  public static notifiesOwners(data: {
    miscDataProps: JSONObject | undefined;
    props: DatabaseCommonInteractionProps;
  }): boolean {
    return (
      data.props.isRoot === true &&
      data.miscDataProps?.["notifyOwners"] === true
    );
  }

  /*
   * The owners handed over with its create, as the create's misc data names
   * them (OwnerRuleAssignment.addOwnersPickedOnCreate).
   */
  public static ownersPicked(context: EpisodeCreatedFollowUpContext): {
    ownerUsers: Array<ObjectID>;
    ownerTeams: Array<ObjectID>;
  } {
    return {
      ownerUsers: context.ownerUserIds,
      ownerTeams: context.ownerTeamIds,
    };
  }

  private static idsToJSON(value: unknown): Array<string> {
    return (Array.isArray(value) ? value : [])
      .map((id: unknown): string => {
        return id ? String(id) : "";
      })
      .filter((id: string): boolean => {
        return Boolean(id);
      });
  }

  private static idsFromJSON(value: unknown): Array<ObjectID> {
    return (Array.isArray(value) ? value : [])
      .filter((id: unknown): id is string => {
        return typeof id === "string" && Boolean(id);
      })
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });
  }
}
