import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Team from "../../../../Models/DatabaseModels/Team";
import TeamService from "../../../../Server/Services/TeamService";
import PublicNoteApprovalEngine, {
  PublicNoteApprovalHost,
  PublicNoteApprovalNoteSummary,
  PublicNoteApprovalPolicySummary,
} from "../../../../Server/Utils/Notes/PublicNoteApprovalEngine";
import PublicNoteApprovalNotifications from "../../../../Server/Utils/Notes/PublicNoteApprovalNotifications";
import PublicNoteApprovalPolicy from "../../../../Server/Utils/Notes/PublicNoteApprovalPolicy";
import ProjectMembership from "../../../../Server/Utils/TeamMember/ProjectMembership";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PublicNoteApproval, {
  PublicNoteApprovalEventType,
  PublicNoteApprovalRound,
  PublicNoteApprovalStatus,
  PublicNoteApprovalStepRule,
} from "../../../../Types/StatusPage/PublicNoteApproval";
import { getJestSpyOn } from "../../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * PUBLIC NOTE APPROVAL READINESS (#11944).
 *
 * An approval step can name an empty team (for example a dedicated approver
 * team created before its members are onboarded), pending invitees who have
 * not accepted yet, or former project members. Or a waiting note's sole active
 * approver may be the person who sent the note (or already approved an earlier
 * step).
 *
 * describePolicy and describeNotes report activeApproverCount (and, per waiting
 * note, eligibleApproverCount) from fresh project membership, leaving counts
 * omitted if membership cannot be read so the Dashboard never warns on a guess.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11944000-0000-4000-8000-000000000001",
);
const NOTE_ID: string = "11944000-0000-4000-8000-000000000002";
const PUBLISHED_NOTE_ID: string = "11944000-0000-4000-8000-000000000003";
const ALICE: string = "11944000-0000-4000-8000-0000000000a1";
const BOB: string = "11944000-0000-4000-8000-0000000000b2";
const PENDING: string = "11944000-0000-4000-8000-0000000000c3";
const EMPTY_TEAM: string = "11944000-0000-4000-8000-0000000000e1";
const ACTIVE_TEAM: string = "11944000-0000-4000-8000-0000000000e2";

function makeTeam(id: string, name: string): Team {
  const team: Team = new Team();
  team._id = id;
  team.name = name;
  return team;
}

function hostWithNotes(
  notes: Array<JSONObject>,
): PublicNoteApprovalHost<BaseModel> {
  return {
    eventType: PublicNoteApprovalEventType.Incident,
    service: {
      findBy: async (): Promise<Array<JSONObject>> => {
        return notes;
      },
    },
  } as unknown as PublicNoteApprovalHost<BaseModel>;
}

function makeRound(
  overrides: Partial<PublicNoteApprovalRound> = {},
): JSONObject {
  return PublicNoteApproval.toJSON({
    ...PublicNoteApproval.startRound({
      now: new Date("2026-12-01T10:00:00.000Z"),
      submittedByUserId: ALICE,
      isEdit: false,
    }),
    ...overrides,
  });
}

beforeEach(() => {
  getJestSpyOn(
    PublicNoteApprovalNotifications,
    "getUserNames",
  ).mockResolvedValue({
    [ALICE]: "Alice",
    [BOB]: "Bob",
    [PENDING]: "pending@acme.com",
  });

  getJestSpyOn(TeamService, "findBy").mockResolvedValue([
    makeTeam(EMPTY_TEAM, "Public Note Approvers"),
    makeTeam(ACTIVE_TEAM, "Comms"),
  ] as never);

  getJestSpyOn(PublicNoteApprovalPolicy, "getUserTeamIds").mockResolvedValue(
    [],
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("PublicNoteApprovalEngine.describePolicy active approver counts", () => {
  test("reports 0 active approvers for an empty team or pending-only step, and deduplicated counts for active steps", async () => {
    const emptyTeamStep: PublicNoteApprovalStepRule = {
      id: "step-empty-team",
      name: "Comms Review",
      order: 1,
      userIds: [],
      teamIds: [EMPTY_TEAM],
    };
    const pendingUserStep: PublicNoteApprovalStepRule = {
      id: "step-pending",
      name: "Legal",
      order: 2,
      userIds: [PENDING],
      teamIds: [],
    };
    const activeStep: PublicNoteApprovalStepRule = {
      id: "step-active",
      name: "Backup",
      order: 3,
      userIds: [ALICE],
      teamIds: [ACTIVE_TEAM],
    };

    getJestSpyOn(PublicNoteApprovalPolicy, "read").mockResolvedValue({
      isRequired: true,
      steps: [emptyTeamStep, pendingUserStep, activeStep],
    });
    getJestSpyOn(ProjectMembership, "getMemberUserIds").mockResolvedValue(
      new Set<string>([ALICE.toLowerCase()]),
    );
    getJestSpyOn(
      PublicNoteApprovalPolicy,
      "getTeamMemberIds",
    ).mockResolvedValue({
      [EMPTY_TEAM]: [],
      [ACTIVE_TEAM]: [ALICE, BOB],
    });

    const summary: PublicNoteApprovalPolicySummary =
      await PublicNoteApprovalEngine.describePolicy({
        host: hostWithNotes([]),
        projectId: PROJECT_ID,
      });

    expect(summary.isRequired).toBe(true);
    expect(summary.steps).toEqual([
      {
        id: "step-empty-team",
        number: 1,
        name: "Comms Review",
        people: [],
        teams: ["Public Note Approvers"],
        activeApproverCount: 0,
      },
      {
        id: "step-pending",
        number: 2,
        name: "Legal",
        people: ["pending@acme.com"],
        teams: [],
        activeApproverCount: 0,
      },
      {
        id: "step-active",
        number: 3,
        name: "Backup",
        people: ["Alice"],
        teams: ["Comms"],
        // Alice appears directly and in ACTIVE_TEAM, counted once + Bob = 2.
        activeApproverCount: 2,
      },
    ]);
  });

  test("omits activeApproverCount when membership lookup fails", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "read").mockResolvedValue({
      isRequired: true,
      steps: [
        {
          id: "step-1",
          order: 1,
          userIds: [],
          teamIds: [EMPTY_TEAM],
        },
      ],
    });
    getJestSpyOn(
      PublicNoteApprovalPolicy,
      "getStepMembership",
    ).mockRejectedValue(new Error("transient db error"));

    const summary: PublicNoteApprovalPolicySummary =
      await PublicNoteApprovalEngine.describePolicy({
        host: hostWithNotes([]),
        projectId: PROJECT_ID,
      });

    expect(summary.steps).toHaveLength(1);
    expect(summary.steps[0]!.activeApproverCount).toBeUndefined();
  });

  test("does not query membership when there are no steps", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "read").mockResolvedValue({
      isRequired: false,
      steps: [],
    });
    const membershipSpy: jest.Spied<
      typeof PublicNoteApprovalPolicy.getStepMembership
    > = jest.spyOn(PublicNoteApprovalPolicy, "getStepMembership");

    const summary: PublicNoteApprovalPolicySummary =
      await PublicNoteApprovalEngine.describePolicy({
        host: hostWithNotes([]),
        projectId: PROJECT_ID,
      });

    expect(summary).toEqual({ isRequired: false, steps: [] });
    expect(membershipSpy).not.toHaveBeenCalled();
  });
});

describe("PublicNoteApprovalEngine.describeNotes active and eligible approver counts", () => {
  test("reports 0 active and 0 eligible approvers when a waiting note targets an empty team", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        order: 1,
        userIds: [],
        teamIds: [EMPTY_TEAM],
      },
    ]);
    getJestSpyOn(
      PublicNoteApprovalPolicy,
      "getTeamMemberIds",
    ).mockResolvedValue({
      [EMPTY_TEAM]: [],
    });

    const summaries: Array<PublicNoteApprovalNoteSummary> =
      await PublicNoteApprovalEngine.describeNotes({
        host: hostWithNotes([
          {
            _id: NOTE_ID,
            isPublished: false,
            approvalStatus: PublicNoteApprovalStatus.WaitingForApproval,
            approval: makeRound({ submittedByUserId: ALICE }),
          },
        ]),
        noteIds: [new ObjectID(NOTE_ID)],
        props: { userId: new ObjectID(ALICE) },
        projectId: PROJECT_ID,
      });

    expect(summaries).toHaveLength(1);
    expect(summaries[0]!.step).toMatchObject({
      teams: ["Public Note Approvers"],
      activeApproverCount: 0,
      eligibleApproverCount: 0,
    });
  });

  test("reports activeApproverCount=1 and eligibleApproverCount=0 when the sole fallback approver sent the note", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        order: 1,
        userIds: [ALICE],
        teamIds: [],
      },
    ]);
    getJestSpyOn(ProjectMembership, "getMemberUserIds").mockResolvedValue(
      new Set<string>([ALICE.toLowerCase()]),
    );

    const summaries: Array<PublicNoteApprovalNoteSummary> =
      await PublicNoteApprovalEngine.describeNotes({
        host: hostWithNotes([
          {
            _id: NOTE_ID,
            isPublished: false,
            approvalStatus: PublicNoteApprovalStatus.WaitingForApproval,
            approval: makeRound({ submittedByUserId: ALICE }),
          },
        ]),
        noteIds: [new ObjectID(NOTE_ID)],
        props: { userId: new ObjectID(BOB) },
        projectId: PROJECT_ID,
      });

    expect(summaries[0]!.step).toMatchObject({
      people: ["Alice"],
      activeApproverCount: 1,
      eligibleApproverCount: 0,
    });
  });

  test("reports activeApproverCount=1 and eligibleApproverCount=0 on step 2 when its sole approver approved step 1", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        name: "Support",
        order: 1,
        userIds: [BOB],
        teamIds: [],
      },
      {
        id: "step-2",
        name: "Legal",
        order: 2,
        userIds: [BOB],
        teamIds: [],
      },
    ]);
    getJestSpyOn(ProjectMembership, "getMemberUserIds").mockResolvedValue(
      new Set<string>([BOB.toLowerCase()]),
    );

    const summaries: Array<PublicNoteApprovalNoteSummary> =
      await PublicNoteApprovalEngine.describeNotes({
        host: hostWithNotes([
          {
            _id: NOTE_ID,
            isPublished: false,
            approvalStatus: PublicNoteApprovalStatus.WaitingForApproval,
            approval: makeRound({
              submittedByUserId: ALICE,
              approvals: [
                {
                  stepId: "step-1",
                  userId: BOB,
                  at: "2026-12-01T10:05:00.000Z",
                },
              ],
            }),
          },
        ]),
        noteIds: [new ObjectID(NOTE_ID)],
        props: { userId: new ObjectID(BOB) },
        projectId: PROJECT_ID,
      });

    expect(summaries[0]!.step).toMatchObject({
      number: 2,
      name: "Legal",
      activeApproverCount: 1,
      eligibleApproverCount: 0,
    });
  });

  test("reports activeApproverCount=2 and eligibleApproverCount=1 when one of two active approvers sent the note", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        order: 1,
        userIds: [],
        teamIds: [ACTIVE_TEAM],
      },
    ]);
    getJestSpyOn(
      PublicNoteApprovalPolicy,
      "getTeamMemberIds",
    ).mockResolvedValue({
      [ACTIVE_TEAM]: [ALICE, BOB],
    });

    const summaries: Array<PublicNoteApprovalNoteSummary> =
      await PublicNoteApprovalEngine.describeNotes({
        host: hostWithNotes([
          {
            _id: NOTE_ID,
            isPublished: false,
            approvalStatus: PublicNoteApprovalStatus.WaitingForApproval,
            approval: makeRound({ submittedByUserId: ALICE }),
          },
        ]),
        noteIds: [new ObjectID(NOTE_ID)],
        props: { userId: new ObjectID(BOB) },
        projectId: PROJECT_ID,
      });

    expect(summaries[0]!.step).toMatchObject({
      activeApproverCount: 2,
      eligibleApproverCount: 1,
    });
  });

  test("skips membership lookup when no described notes are waiting", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        order: 1,
        userIds: [],
        teamIds: [EMPTY_TEAM],
      },
    ]);
    const membershipSpy: jest.Spied<
      typeof PublicNoteApprovalPolicy.getStepMembership
    > = jest.spyOn(PublicNoteApprovalPolicy, "getStepMembership");

    const summaries: Array<PublicNoteApprovalNoteSummary> =
      await PublicNoteApprovalEngine.describeNotes({
        host: hostWithNotes([
          {
            _id: PUBLISHED_NOTE_ID,
            isPublished: true,
            approvalStatus: PublicNoteApprovalStatus.Approved,
            approval: makeRound({
              approvals: [
                {
                  stepId: "step-1",
                  userId: BOB,
                  at: "2026-12-01T10:05:00.000Z",
                },
              ],
            }),
          },
        ]),
        noteIds: [new ObjectID(PUBLISHED_NOTE_ID)],
        props: { userId: new ObjectID(ALICE) },
        projectId: PROJECT_ID,
      });

    expect(summaries).toHaveLength(1);
    expect(summaries[0]!.step).toBeUndefined();
    expect(membershipSpy).not.toHaveBeenCalled();
  });

  test("omits counts on waiting notes when membership lookup fails", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        order: 1,
        userIds: [],
        teamIds: [EMPTY_TEAM],
      },
    ]);
    getJestSpyOn(
      PublicNoteApprovalPolicy,
      "getStepMembership",
    ).mockRejectedValue(new Error("db offline"));

    const summaries: Array<PublicNoteApprovalNoteSummary> =
      await PublicNoteApprovalEngine.describeNotes({
        host: hostWithNotes([
          {
            _id: NOTE_ID,
            isPublished: false,
            approvalStatus: PublicNoteApprovalStatus.WaitingForApproval,
            approval: makeRound({ submittedByUserId: ALICE }),
          },
        ]),
        noteIds: [new ObjectID(NOTE_ID)],
        props: { userId: new ObjectID(ALICE) },
        projectId: PROJECT_ID,
      });

    expect(summaries[0]!.step?.activeApproverCount).toBeUndefined();
    expect(summaries[0]!.step?.eligibleApproverCount).toBeUndefined();
  });
});
