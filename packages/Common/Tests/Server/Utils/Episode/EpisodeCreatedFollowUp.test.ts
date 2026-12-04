import EpisodeCreatedFollowUp, {
  EpisodeCreatedFollowUpContext,
  EpisodeCreatedStep,
} from "../../../../Server/Utils/Episode/EpisodeCreatedFollowUp";
import GroupingRuleEpisodeAdditionsUtil, {
  GroupingRuleEpisodeAdditions,
} from "../../../../Server/Utils/Episode/GroupingRuleEpisodeAdditions";
import HandedOverOwners from "../../../../Server/Utils/RecordCreatedFollowUp/HandedOverOwners";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { StartingStage } from "../../../../Utils/StartingStage";
import { describe, expect, test } from "@jest/globals";

/*
 * What a new episode's follow-up job keeps from its create (#12531): how far
 * along it started, when its feed starts, who created it, the records it
 * was created with and the owners picked on its form - or, for one a
 * grouping rule opens, the rule's owners, to be told, and what else the rule
 * gives it (#12693). The job keeps it as
 * JSON in Valkey, so it has to come back as it went in - and a context that
 * is missing or malformed must still give the steps something to run on.
 */

const FEED_STARTS_AT: Date = new Date("2026-12-04T08:15:00.000Z");
const CREATOR: ObjectID = new ObjectID("12531000-0000-4000-8000-000000000001");
const MEMBER_A: ObjectID = new ObjectID("12531000-0000-4000-8000-000000000002");
const MEMBER_B: ObjectID = new ObjectID("12531000-0000-4000-8000-000000000003");
const OWNER_USER: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000004",
);
const OWNER_TEAM: ObjectID = new ObjectID(
  "12531000-0000-4000-8000-000000000005",
);
const ROLE: ObjectID = new ObjectID("12693000-0000-4000-8000-000000000006");

// As Valkey hands a job's data back: JSON, through and through.
function throughValkey(context: JSONObject): JSONObject {
  return JSON.parse(JSON.stringify(context)) as JSONObject;
}

describe("EpisodeCreatedFollowUp", () => {
  test("keeps the create's context as JSON, and reads it back as it went in", () => {
    const json: JSONObject = EpisodeCreatedFollowUp.toJSON({
      startingStage: StartingStage.Acknowledged,
      feedStartsAt: FEED_STARTS_AT,
      creatingUserId: CREATOR,
      memberIds: [MEMBER_A, MEMBER_B],
      miscDataProps: {
        ownerUsers: [OWNER_USER],
        ownerTeams: [OWNER_TEAM],
        // A person's create cannot ask for this: left out.
        notifyOwners: true,
      },
      props: { userId: CREATOR },
    });

    expect(throughValkey(json)).toEqual({
      startingStage: StartingStage.Acknowledged,
      feedStartsAt: FEED_STARTS_AT.toISOString(),
      creatingUserId: CREATOR.toString(),
      memberIds: [MEMBER_A.toString(), MEMBER_B.toString()],
      ownerUserIds: [OWNER_USER.toString()],
      ownerTeamIds: [OWNER_TEAM.toString()],
    });

    const context: EpisodeCreatedFollowUpContext =
      EpisodeCreatedFollowUp.fromJSON(throughValkey(json));

    expect(context.startingStage).toBe(StartingStage.Acknowledged);
    expect(context.feedStartsAt).toEqual(FEED_STARTS_AT);
    expect(context.creatingUserId?.toString()).toBe(CREATOR.toString());
    expect(context.memberIds.map(String)).toEqual([
      MEMBER_A.toString(),
      MEMBER_B.toString(),
    ]);
    expect(
      EpisodeCreatedFollowUp.ownersPicked(context).ownerUsers.map(String),
    ).toEqual([OWNER_USER.toString()]);
    expect(
      EpisodeCreatedFollowUp.ownersPicked(context).ownerTeams.map(String),
    ).toEqual([OWNER_TEAM.toString()]);
    // Added quietly, as a form's owners always were.
    expect(context.notifyOwners).toBe(false);
    expect(context.groupingRuleAdditions).toBeNull();
  });

  test("a create by an API key or a workflow names nobody, and one with nothing picked keeps empty lists", () => {
    const json: JSONObject = EpisodeCreatedFollowUp.toJSON({
      startingStage: StartingStage.Open,
      feedStartsAt: undefined,
      creatingUserId: undefined,
      memberIds: [],
      miscDataProps: undefined,
      props: {},
    });

    expect(json).toEqual({
      startingStage: StartingStage.Open,
      memberIds: [],
      ownerUserIds: [],
      ownerTeamIds: [],
    });

    const context: EpisodeCreatedFollowUpContext =
      EpisodeCreatedFollowUp.fromJSON(json);

    expect(context.creatingUserId).toBeUndefined();
    expect(context.feedStartsAt).toBeUndefined();
    expect(context.memberIds).toEqual([]);
  });

  test("a context that is missing or malformed reads as an open episode with nothing more to go on", () => {
    const context: EpisodeCreatedFollowUpContext =
      EpisodeCreatedFollowUp.fromJSON({
        startingStage: "Sideways",
        feedStartsAt: "not a date",
        creatingUserId: 42,
        memberIds: "not a list",
        ownerUserIds: [null, "", 7],
        notifyOwners: "yes",
        groupingRuleAdditions: "not an object",
      } as unknown as JSONObject);

    expect(context).toEqual({
      startingStage: StartingStage.Open,
      feedStartsAt: undefined,
      creatingUserId: undefined,
      memberIds: [],
      ownerUserIds: [],
      ownerTeamIds: [],
      notifyOwners: false,
      groupingRuleAdditions: null,
    });
  });

  /*
   * An episode a grouping rule opens (#12693): the engine hands the rule's
   * Episode Owners over with the create, to be told they were added, and
   * what else the rule gives it. Should the server that made it stop
   * first, its job adds them - so the job keeps them too.
   */
  test("a grouping rule's create keeps its owners told and what the rule adds, and reads them back as they went in", () => {
    const additions: GroupingRuleEpisodeAdditions = {
      memberRoles: [{ userId: MEMBER_A.toString(), roleId: ROLE.toString() }],
      createdEntry: {
        feedInfoInMarkdown:
          "**Episode Created** by grouping rule **Payments storms**",
        moreInformationInMarkdown:
          "**Rule:** Payments storms\n\n**Grouping by: Monitor**",
      },
    };

    const json: JSONObject = EpisodeCreatedFollowUp.toJSON({
      startingStage: StartingStage.Open,
      feedStartsAt: FEED_STARTS_AT,
      creatingUserId: undefined,
      memberIds: [MEMBER_B],
      miscDataProps: {
        ...HandedOverOwners.toMiscDataProps({
          userIds: [OWNER_USER],
          teamIds: [OWNER_TEAM],
        }),
        ...GroupingRuleEpisodeAdditionsUtil.toMiscDataProps(additions),
      },
      props: { isRoot: true },
    });

    expect(throughValkey(json)).toEqual({
      startingStage: StartingStage.Open,
      feedStartsAt: FEED_STARTS_AT.toISOString(),
      memberIds: [MEMBER_B.toString()],
      ownerUserIds: [OWNER_USER.toString()],
      ownerTeamIds: [OWNER_TEAM.toString()],
      notifyOwners: true,
      groupingRuleAdditions: additions,
    });

    const context: EpisodeCreatedFollowUpContext =
      EpisodeCreatedFollowUp.fromJSON(throughValkey(json));

    expect(context.notifyOwners).toBe(true);
    expect(context.groupingRuleAdditions).toEqual(additions);
    expect(
      EpisodeCreatedFollowUp.ownersPicked(context).ownerUsers.map(String),
    ).toEqual([OWNER_USER.toString()]);
  });

  test("REGRESSION: a person's create that names the same keys in its body keeps neither - only OneUptime's own create asks for them", () => {
    const json: JSONObject = EpisodeCreatedFollowUp.toJSON({
      startingStage: StartingStage.Open,
      feedStartsAt: undefined,
      creatingUserId: CREATOR,
      memberIds: [],
      miscDataProps: {
        ownerUsers: [OWNER_USER],
        notifyOwners: true,
        groupingRuleAdditions: {
          createdEntry: {
            feedInfoInMarkdown: "**Episode Created** by grouping rule **Mine**",
            moreInformationInMarkdown: "",
          },
        },
      },
      props: { userId: CREATOR },
    });

    expect(json["notifyOwners"]).toBeUndefined();
    expect(json["groupingRuleAdditions"]).toBeUndefined();
    // Its own picks are still its own.
    expect(json["ownerUserIds"]).toEqual([OWNER_USER.toString()]);
  });

  test("its owners are told they were added only at OneUptime's own ask", () => {
    const asked: JSONObject = { notifyOwners: true };

    expect(
      EpisodeCreatedFollowUp.notifiesOwners({
        miscDataProps: asked,
        props: { isRoot: true },
      }),
    ).toBe(true);
    expect(
      EpisodeCreatedFollowUp.notifiesOwners({
        miscDataProps: asked,
        props: { userId: CREATOR },
      }),
    ).toBe(false);
    expect(
      EpisodeCreatedFollowUp.notifiesOwners({
        miscDataProps: { notifyOwners: "true" },
        props: { isRoot: true },
      }),
    ).toBe(false);
    expect(
      EpisodeCreatedFollowUp.notifiesOwners({
        miscDataProps: undefined,
        props: { isRoot: true },
      }),
    ).toBe(false);
  });

  test("no first step and no later step share a name: a job's progress tells them apart", () => {
    const names: Array<string> = Object.values(EpisodeCreatedStep);

    expect(new Set(names).size).toBe(names.length);
  });
});
