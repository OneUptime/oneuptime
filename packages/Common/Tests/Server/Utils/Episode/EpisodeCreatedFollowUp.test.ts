import EpisodeCreatedFollowUp, {
  EpisodeCreatedFollowUpContext,
  EpisodeCreatedStep,
} from "../../../../Server/Utils/Episode/EpisodeCreatedFollowUp";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { StartingStage } from "../../../../Utils/StartingStage";
import { describe, expect, test } from "@jest/globals";

/*
 * What a new episode's follow-up job keeps from its create (#12531): how far
 * along it started, when its feed starts, who created it, the records it
 * was created with and the owners picked on its form. The job keeps it as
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
        // Not the job's: left out.
        notifyOwners: true,
      },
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
  });

  test("a create by an API key or a workflow names nobody, and one with nothing picked keeps empty lists", () => {
    const json: JSONObject = EpisodeCreatedFollowUp.toJSON({
      startingStage: StartingStage.Open,
      feedStartsAt: undefined,
      creatingUserId: undefined,
      memberIds: [],
      miscDataProps: undefined,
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
      } as unknown as JSONObject);

    expect(context).toEqual({
      startingStage: StartingStage.Open,
      feedStartsAt: undefined,
      creatingUserId: undefined,
      memberIds: [],
      ownerUserIds: [],
      ownerTeamIds: [],
    });
  });

  test("no first step and no later step share a name: a job's progress tells them apart", () => {
    const names: Array<string> = Object.values(EpisodeCreatedStep);

    expect(new Set(names).size).toBe(names.length);
  });
});
