import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import StartingStageUtil, { StartingStage } from "../../../Utils/StartingStage";
import OwnerRuleAssignment from "../Rules/OwnerRuleAssignment";

/*
 * WHAT A NEW EPISODE'S FOLLOW-UP JOB KEEPS FROM ITS CREATE (#12531).
 *
 * An incident or alert episode's create queues a follow-up job
 * (RecordCreatedFollowUp), which runs the rest of its steps - its channels
 * and its "Episode Created" message - or every step, when the server that
 * made it stopped first. The episode keeps most of what those steps read.
 * What it does not keep, the job keeps: how far along it started, when its
 * feed starts, who created it, the records it was created with and the
 * owners picked on its create form. Written as the create queues the job
 * (toJSON), read back by the job's steps (fromJSON).
 */

// The step names of an episode's create, shared by its two services.
export const EpisodeCreatedStep: Readonly<{
  Privacy: string;
  FirstState: string;
  MembersAdded: string;
  Owners: string;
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
  // The owners picked on its create form, asked about before it was saved.
  ownerUserIds: Array<ObjectID>;
  ownerTeamIds: Array<ObjectID>;
}

export default class EpisodeCreatedFollowUp {
  /*
   * The context of an episode's create, as its job keeps it. The owners
   * picked on its form are read from the create's misc data
   * (OwnerRuleAssignment.getOwnersPicked).
   */
  public static toJSON(data: {
    startingStage: StartingStage;
    feedStartsAt: Date | undefined;
    creatingUserId: ObjectID | undefined;
    memberIds: Array<ObjectID>;
    miscDataProps: JSONObject | undefined;
  }): JSONObject {
    const picked: JSONObject = OwnerRuleAssignment.getOwnersPicked(
      data.miscDataProps,
    );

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
    };
  }

  /*
   * The owners picked on its create form, as the create's misc data names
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
