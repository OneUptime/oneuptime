import HandedOverOwners from "../../../../Server/Utils/RecordCreatedFollowUp/HandedOverOwners";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * The owners OneUptime's own code hands over with a new incident's or
 * alert's create (#12533, #12642), in the miscDataProps keys the record's
 * first steps and its follow-up job read: ownerUsers, ownerTeams, and
 * notifyOwners, which only a root create's is honoured.
 */

const ALICE: ObjectID = new ObjectID("12642000-0000-4000-8000-0000000000a1");
const BOB: ObjectID = new ObjectID("12642000-0000-4000-8000-0000000000a2");
const STORE_OPS: ObjectID = new ObjectID(
  "12642000-0000-4000-8000-0000000000b1",
);

describe("HandedOverOwners.toMiscDataProps", () => {
  test("hands people and teams over to be told", () => {
    expect(
      HandedOverOwners.toMiscDataProps({
        userIds: [ALICE, BOB],
        teamIds: [STORE_OPS],
      }),
    ).toEqual({
      ownerUsers: [ALICE, BOB],
      ownerTeams: [STORE_OPS],
      notifyOwners: true,
    });
  });

  test("hands over people alone, or teams alone", () => {
    expect(
      HandedOverOwners.toMiscDataProps({ userIds: [ALICE], teamIds: [] }),
    ).toEqual({ ownerUsers: [ALICE], ownerTeams: [], notifyOwners: true });
    expect(
      HandedOverOwners.toMiscDataProps({ userIds: [], teamIds: [STORE_OPS] }),
    ).toEqual({ ownerUsers: [], ownerTeams: [STORE_OPS], notifyOwners: true });
  });

  test("hands over nothing, not even the ask to tell, when there is nobody", () => {
    expect(
      HandedOverOwners.toMiscDataProps({ userIds: [], teamIds: [] }),
    ).toEqual({});
  });

  test("keeps the ids it is given, in their order", () => {
    const props: Record<string, unknown> = HandedOverOwners.toMiscDataProps({
      userIds: [BOB, ALICE],
      teamIds: [STORE_OPS],
    });

    expect(props["ownerUsers"]).toEqual([BOB, ALICE]);
    expect((props["ownerUsers"] as Array<ObjectID>)[0]).toBe(BOB);
  });
});
