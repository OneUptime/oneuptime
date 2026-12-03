import { QueueJob } from "Common/Server/Infrastructure/Queue";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import { TEAM_MEMBER_SEAT_SYNC_JOB } from "Common/Server/Utils/Billing/TeamMemberSeatSyncJob";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import JobDictionary from "App/FeatureSet/Workers/Utils/JobDictionary";
import { syncTeamMemberSeats } from "../../../../Server/Billing/Jobs/SyncTeamMemberSeats";

/*
 * A project's seat sync, as the Worker runs it (#12354): a membership change
 * queued it (TeamMemberSeatSyncJob), and it syncs the seats of the project
 * the job names with the payment provider, to the people the project has
 * when it runs.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12354000-0000-4000-8000-0000000000c1",
);

let sync: jest.SpyInstance;
let warn: jest.SpyInstance;

function jobWith(data: Record<string, unknown>): QueueJob {
  return {
    id: "team-member-seat-sync-test",
    name: TEAM_MEMBER_SEAT_SYNC_JOB,
    data: data,
  } as unknown as QueueJob;
}

beforeEach(() => {
  sync = jest
    .spyOn(
      TeamMemberService,
      "updateSubscriptionSeatsByUniqueTeamMembersInProject",
    )
    .mockResolvedValue(undefined);
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the seat sync job", () => {
  test("is the Worker's job of that name: requiring the module registers it", () => {
    expect(JobDictionary.has(TEAM_MEMBER_SEAT_SYNC_JOB)).toBe(true);
    expect(JobDictionary.getJobFunction(TEAM_MEMBER_SEAT_SYNC_JOB)).toBe(
      syncTeamMemberSeats,
    );
    expect(TEAM_MEMBER_SEAT_SYNC_JOB).toBe("TeamMember:SyncSubscriptionSeats");
  });

  test("syncs the seats of the project the job names", async () => {
    await syncTeamMemberSeats(jobWith({ projectId: PROJECT_ID.toString() }));

    expect(sync).toHaveBeenCalledTimes(1);
    expect((sync.mock.calls[0]![0] as ObjectID).toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(warn).not.toHaveBeenCalled();
  });

  test.each([
    ["no project", {}],
    ["an empty project", { projectId: "" }],
    ["a project that is not text", { projectId: 12354 }],
    ["a project that is not an id", { projectId: "project-12354" }],
  ])(
    "a job that names %s is dropped with a warning, and syncs nothing",
    async (_case: string, data: Record<string, unknown>) => {
      await expect(syncTeamMemberSeats(jobWith(data))).resolves.toBeUndefined();

      expect(sync).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledWith(
        "TeamMember:SyncSubscriptionSeats: a job that does not say which project it is for was dropped.",
      );
    },
  );

  test("a job without data is dropped the same way", async () => {
    await expect(syncTeamMemberSeats()).resolves.toBeUndefined();

    expect(sync).not.toHaveBeenCalled();
    expect(warn).toHaveBeenCalledTimes(1);
  });

  test("a sync that fails fails the job, so BullMQ runs it again", async () => {
    const error: Error = new Error("Too many requests to the billing provider");
    sync.mockRejectedValue(error);

    await expect(
      syncTeamMemberSeats(jobWith({ projectId: PROJECT_ID.toString() })),
    ).rejects.toBe(error);
  });
});
