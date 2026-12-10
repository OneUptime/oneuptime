import Project from "../../../../Models/DatabaseModels/Project";
import PublicNoteApprovalStep from "../../../../Models/DatabaseModels/PublicNoteApprovalStep";
import Team from "../../../../Models/DatabaseModels/Team";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import ProjectReferencesService from "../../../../Server/Services/ProjectReferencesService";
import ProjectService from "../../../../Server/Services/ProjectService";
import PublicNoteApprovalStepService from "../../../../Server/Services/PublicNoteApprovalStepService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../../Server/Types/Database/DeleteBy";
import UpdateBy from "../../../../Server/Types/Database/UpdateBy";
import PublicNoteApprovalPolicy, {
  PUBLIC_NOTE_APPROVAL_SWITCH_COLUMNS,
  PublicNoteApprovalPolicyMessages,
} from "../../../../Server/Utils/Notes/PublicNoteApprovalPolicy";
import ProjectMembership from "../../../../Server/Utils/TeamMember/ProjectMembership";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PublicNoteApproval, {
  PublicNoteApprovalEventType,
  PublicNoteApprovalStepRule,
} from "../../../../Types/StatusPage/PublicNoteApproval";
import { getJestSpyOn } from "../../../Spy";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * A project's public note approval (issue #5720): whether it is on for a
 * kind of event, and the steps that approve. Read fresh every time. Turning
 * it on takes a step that names somebody, every step names somebody, and
 * the last step of a kind stays while approval is on - a note never waits
 * for nobody.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const ALICE: string = "a1a1a1a1-0000-4000-8000-000000000001";
const TEAM: string = "d4d4d4d4-0000-4000-8000-000000000004";

function user(id: string): User {
  const record: User = new User();
  record._id = id;
  return record;
}

function team(id: string): Team {
  const record: Team = new Team();
  record._id = id;
  return record;
}

function storedStep(data: {
  id: string;
  name?: string;
  order?: number;
  users?: Array<string>;
  teams?: Array<string>;
}): PublicNoteApprovalStep {
  const step: PublicNoteApprovalStep = new PublicNoteApprovalStep();
  step._id = data.id;
  if (data.name !== undefined) {
    step.name = data.name;
  }
  if (data.order !== undefined) {
    step.order = data.order;
  }
  step.approverUsers = (data.users || []).map(user);
  step.approverTeams = (data.teams || []).map(team);
  return step;
}

function rule(
  overrides: Partial<PublicNoteApprovalStepRule> = {},
): PublicNoteApprovalStepRule {
  return { id: "s1", order: 1, userIds: [], teamIds: [], ...overrides };
}

async function refusalOf(run: () => Promise<unknown>): Promise<Error> {
  try {
    await run();
  } catch (error) {
    return error as Error;
  }

  throw new Error("Expected a refusal");
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("PublicNoteApprovalPolicy.isRequired", () => {
  test("reads the project's switch for the kind, as OneUptime", async () => {
    for (const eventType of Object.values(PublicNoteApprovalEventType)) {
      for (const value of [true, false, null, undefined]) {
        const project: Project = new Project();
        project.setColumnValue(
          PUBLIC_NOTE_APPROVAL_SWITCH_COLUMNS[eventType],
          value as never,
        );

        const find: jest.Spied<typeof ProjectService.findOneById> = jest
          .spyOn(ProjectService, "findOneById")
          .mockResolvedValue(project as never);

        expect(
          await PublicNoteApprovalPolicy.isRequired({
            projectId: PROJECT_ID,
            eventType,
          }),
        ).toBe(value === true);

        expect(find).toHaveBeenCalledWith({
          id: PROJECT_ID,
          select: { [PUBLIC_NOTE_APPROVAL_SWITCH_COLUMNS[eventType]]: true },
          props: { isRoot: true },
        });

        find.mockRestore();
      }
    }
  });

  test("a project not found asks for nothing", async () => {
    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
      null as never,
    );

    expect(
      await PublicNoteApprovalPolicy.isRequired({
        projectId: PROJECT_ID,
        eventType: PublicNoteApprovalEventType.Incident,
      }),
    ).toBe(false);
  });

  test("incidents and episodes share one switch; maintenance has its own", () => {
    expect(PUBLIC_NOTE_APPROVAL_SWITCH_COLUMNS).toEqual({
      [PublicNoteApprovalEventType.Incident]:
        "requireApprovalForIncidentPublicNotes",
      [PublicNoteApprovalEventType.ScheduledMaintenance]:
        "requireApprovalForScheduledMaintenancePublicNotes",
    });
  });
});

describe("PublicNoteApprovalPolicy.getSteps", () => {
  test("the kind's steps of the project, with who each names, each once", async () => {
    const find: jest.Spied<typeof PublicNoteApprovalStepService.findBy> = jest
      .spyOn(PublicNoteApprovalStepService, "findBy")
      .mockResolvedValue([
        storedStep({
          id: "s1",
          name: "  Support  ",
          order: 1,
          users: [ALICE, ALICE],
          teams: [TEAM],
        }),
        storedStep({ id: "s2", name: "   ", order: 2 }),
        storedStep({ id: "s3" }),
      ] as never);

    expect(
      await PublicNoteApprovalPolicy.getSteps({
        projectId: PROJECT_ID,
        eventType: PublicNoteApprovalEventType.ScheduledMaintenance,
      }),
    ).toEqual([
      {
        id: "s1",
        name: "Support",
        order: 1,
        createdAt: null,
        userIds: [ALICE],
        teamIds: [TEAM],
      },
      { id: "s2", order: 2, createdAt: null, userIds: [], teamIds: [] },
      // A step without a place keeps none: not 0, which put it first.
      { id: "s3", order: null, createdAt: null, userIds: [], teamIds: [] },
    ]);

    const query: any = (find.mock.calls[0]![0] as any).query;
    expect(query).toEqual({
      projectId: PROJECT_ID,
      eventType: PublicNoteApprovalEventType.ScheduledMaintenance,
    });
    // When each was made, for the order of two steps at one place.
    expect((find.mock.calls[0]![0] as any).select.createdAt).toBe(true);
  });

  /*
   * Issue #9655: a step without a place went first (it was read as 0), and
   * two steps at one place went by id, where the steps' list shows a step
   * without a place last and twins the older first.
   */
  test("a note goes through a step without a place last, and through two steps at one place the older first, as the list shows them", async () => {
    const older: PublicNoteApprovalStep = storedStep({
      id: "s9",
      order: 2,
      users: [ALICE],
    });
    older.createdAt = new Date("2026-01-01T00:00:00.000Z");
    const newer: PublicNoteApprovalStep = storedStep({
      id: "s1",
      order: 2,
      users: [ALICE],
    });
    newer.createdAt = new Date("2026-03-01T00:00:00.000Z");
    const unplaced: PublicNoteApprovalStep = storedStep({
      id: "s0",
      users: [ALICE],
    });
    unplaced.createdAt = new Date("2025-01-01T00:00:00.000Z");
    const first: PublicNoteApprovalStep = storedStep({
      id: "s5",
      order: 1,
      users: [ALICE],
    });

    getJestSpyOn(PublicNoteApprovalStepService, "findBy").mockResolvedValue([
      unplaced,
      newer,
      first,
      older,
    ] as never);

    const steps: Array<PublicNoteApprovalStepRule> =
      await PublicNoteApprovalPolicy.getSteps({
        projectId: PROJECT_ID,
        eventType: PublicNoteApprovalEventType.Incident,
      });

    expect(
      PublicNoteApproval.sortSteps(steps).map(
        (step: PublicNoteApprovalStepRule): string => {
          return step.id;
        },
      ),
    ).toEqual(["s5", "s9", "s1", "s0"]);
  });
});

describe("PublicNoteApprovalPolicy.assertCanTurnOn", () => {
  test("turning a kind on takes a step that names somebody", async () => {
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      rule(),
    ]);

    const refusal: Error = await refusalOf(() => {
      return PublicNoteApprovalPolicy.assertCanTurnOn({
        projectIds: [PROJECT_ID],
        written: { requireApprovalForIncidentPublicNotes: true },
      });
    });

    expect(refusal).toBeInstanceOf(BadDataException);
    expect(refusal.message).toBe(
      PublicNoteApprovalPolicyMessages.noApproverToTurnOn(
        PublicNoteApprovalEventType.Incident,
      ),
    );
  });

  test("a step with a person, or a team, is enough", async () => {
    for (const steps of [
      [rule({ userIds: [ALICE] })],
      [rule(), rule({ id: "s2", teamIds: [TEAM] })],
    ]) {
      getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue(
        steps,
      );

      await expect(
        PublicNoteApprovalPolicy.assertCanTurnOn({
          projectIds: [PROJECT_ID],
          written: { requireApprovalForScheduledMaintenancePublicNotes: true },
        }),
      ).resolves.toBeUndefined();
    }
  });

  test("a write that leaves the switches alone, or turns them off, asks nothing", async () => {
    const getSteps: jest.Spied<typeof PublicNoteApprovalPolicy.getSteps> = jest
      .spyOn(PublicNoteApprovalPolicy, "getSteps")
      .mockResolvedValue([]);

    for (const written of [
      {},
      { requireApprovalForIncidentPublicNotes: false },
      { requireApprovalForScheduledMaintenancePublicNotes: null },
    ]) {
      await PublicNoteApprovalPolicy.assertCanTurnOn({
        projectIds: [PROJECT_ID],
        written: written as never,
      });
    }

    expect(getSteps).not.toHaveBeenCalled();
  });

  test("the maintenance switch is checked against maintenance steps", async () => {
    const getSteps: jest.Spied<typeof PublicNoteApprovalPolicy.getSteps> = jest
      .spyOn(PublicNoteApprovalPolicy, "getSteps")
      .mockResolvedValue([]);

    const refusal: Error = await refusalOf(() => {
      return PublicNoteApprovalPolicy.assertCanTurnOn({
        projectIds: [PROJECT_ID],
        written: { requireApprovalForScheduledMaintenancePublicNotes: true },
      });
    });

    expect(refusal.message).toContain("scheduled maintenance");
    expect(getSteps).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      eventType: PublicNoteApprovalEventType.ScheduledMaintenance,
    });
  });
});

describe("PublicNoteApprovalPolicy: teams", () => {
  test("a person's teams are those they accepted, each once", async () => {
    const find: jest.Spied<typeof TeamMemberService.findBy> = jest
      .spyOn(TeamMemberService, "findBy")
      .mockResolvedValue([
        Object.assign(new TeamMember(), { teamId: new ObjectID(TEAM) }),
        Object.assign(new TeamMember(), { teamId: new ObjectID(TEAM) }),
        new TeamMember(),
      ] as never);

    expect(
      await PublicNoteApprovalPolicy.getUserTeamIds({
        projectId: PROJECT_ID,
        userId: new ObjectID(ALICE),
      }),
    ).toEqual([TEAM]);
    expect((find.mock.calls[0]![0] as any).query.hasAcceptedInvitation).toBe(
      true,
    );
  });

  test("the members of teams, by team; no teams reads nothing", async () => {
    const find: jest.Spied<typeof TeamMemberService.findBy> = jest
      .spyOn(TeamMemberService, "findBy")
      .mockResolvedValue([
        Object.assign(new TeamMember(), {
          teamId: new ObjectID(TEAM),
          userId: new ObjectID(ALICE),
        }),
        Object.assign(new TeamMember(), {
          teamId: new ObjectID(TEAM),
          userId: new ObjectID(ALICE),
        }),
        Object.assign(new TeamMember(), { teamId: new ObjectID(TEAM) }),
      ] as never);

    expect(
      await PublicNoteApprovalPolicy.getTeamMemberIds({
        projectId: PROJECT_ID,
        teamIds: [TEAM],
      }),
    ).toEqual({ [TEAM]: [ALICE] });

    find.mockClear();

    expect(
      await PublicNoteApprovalPolicy.getTeamMemberIds({
        projectId: PROJECT_ID,
        teamIds: [],
      }),
    ).toEqual({});
    expect(find).not.toHaveBeenCalled();
  });

  test("getStepMembership batches direct user and team membership lookups across steps", async () => {
    const memberIdsSpy: jest.Spied<typeof ProjectMembership.getMemberUserIds> =
      jest
        .spyOn(ProjectMembership, "getMemberUserIds")
        .mockResolvedValue(new Set<string>([ALICE.toLowerCase()]));
    const teamMembersSpy: jest.Spied<
      typeof PublicNoteApprovalPolicy.getTeamMemberIds
    > = jest
      .spyOn(PublicNoteApprovalPolicy, "getTeamMemberIds")
      .mockResolvedValue({ [TEAM]: [ALICE] });

    const membership: {
      acceptedUserIds: Set<string>;
      teamMembers: Record<string, Array<string>>;
    } = await PublicNoteApprovalPolicy.getStepMembership({
      projectId: PROJECT_ID,
      steps: [
        rule({ id: "s1", userIds: [ALICE], teamIds: [TEAM] }),
        rule({ id: "s2", userIds: [ALICE], teamIds: [TEAM] }),
      ],
    });

    expect(membership.acceptedUserIds).toEqual(
      new Set<string>([ALICE.toLowerCase()]),
    );
    expect(membership.teamMembers).toEqual({ [TEAM]: [ALICE] });
    expect(memberIdsSpy).toHaveBeenCalledTimes(1);
    expect(memberIdsSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      userIds: [ALICE],
    });
    expect(teamMembersSpy).toHaveBeenCalledTimes(1);
    expect(teamMembersSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      teamIds: [TEAM],
    });

    memberIdsSpy.mockClear();
    teamMembersSpy.mockClear();

    // Only teams (e.g., an empty approver team): skips direct user membership lookup.
    await PublicNoteApprovalPolicy.getStepMembership({
      projectId: PROJECT_ID,
      steps: [rule({ id: "s1", teamIds: [TEAM] })],
    });
    expect(memberIdsSpy).not.toHaveBeenCalled();
    expect(teamMembersSpy).toHaveBeenCalledTimes(1);

    memberIdsSpy.mockClear();
    teamMembersSpy.mockClear();

    // No steps: reads nothing at all.
    expect(
      await PublicNoteApprovalPolicy.getStepMembership({
        projectId: PROJECT_ID,
        steps: [],
      }),
    ).toEqual({
      acceptedUserIds: new Set<string>(),
      teamMembers: {},
    });
    expect(memberIdsSpy).not.toHaveBeenCalled();
    expect(teamMembersSpy).not.toHaveBeenCalled();
  });
});

describe("PublicNoteApprovalStepService: every step names somebody", () => {
  interface StepHooks {
    onBeforeCreate: (createBy: CreateBy<PublicNoteApprovalStep>) => Promise<{
      createBy: CreateBy<PublicNoteApprovalStep>;
    }>;
    onBeforeUpdate: (updateBy: UpdateBy<PublicNoteApprovalStep>) => Promise<{
      updateBy: UpdateBy<PublicNoteApprovalStep>;
    }>;
    onBeforeDelete: (deleteBy: DeleteBy<PublicNoteApprovalStep>) => Promise<{
      deleteBy: DeleteBy<PublicNoteApprovalStep>;
    }>;
  }

  const hooks: StepHooks =
    PublicNoteApprovalStepService as unknown as StepHooks;

  function passReferences(): void {
    getJestSpyOn(
      ProjectReferencesService.prototype as unknown as StepHooks,
      "onBeforeCreate",
    ).mockImplementation((async (createBy: unknown) => {
      return { createBy, carryForward: null };
    }) as never);
    getJestSpyOn(
      ProjectReferencesService.prototype as unknown as StepHooks,
      "onBeforeUpdate",
    ).mockImplementation((async (updateBy: unknown) => {
      return { updateBy, carryForward: null };
    }) as never);
  }

  function newStep(data: {
    eventType?: string;
    users?: Array<string>;
    teams?: Array<string>;
  }): PublicNoteApprovalStep {
    const step: PublicNoteApprovalStep = new PublicNoteApprovalStep();
    step.projectId = PROJECT_ID;
    step.eventType = (data.eventType ??
      PublicNoteApprovalEventType.Incident) as PublicNoteApprovalEventType;
    step.approverUsers = (data.users || []).map(user);
    step.approverTeams = (data.teams || []).map(team);
    return step;
  }

  test("a step that names nobody is refused", async () => {
    passReferences();

    const refusal: Error = await refusalOf(() => {
      return hooks.onBeforeCreate({
        data: newStep({}),
        props: { isRoot: true },
      });
    });

    expect(refusal).toBeInstanceOf(BadDataException);
    expect(refusal.message).toBe(
      PublicNoteApprovalPolicyMessages.stepNeedsApprover,
    );
  });

  test("a step for an unknown kind of note is refused", async () => {
    passReferences();

    const refusal: Error = await refusalOf(() => {
      return hooks.onBeforeCreate({
        data: newStep({ eventType: "Alert", users: [ALICE] }),
        props: { isRoot: true },
      });
    });

    expect(refusal).toBeInstanceOf(BadDataException);
    expect(refusal.message).toContain("Incident or ScheduledMaintenance");
  });

  test("a step naming a person, or a team, is created", async () => {
    passReferences();

    for (const step of [
      newStep({ users: [ALICE] }),
      newStep({
        eventType: PublicNoteApprovalEventType.ScheduledMaintenance,
        teams: [TEAM],
      }),
    ]) {
      await expect(
        hooks.onBeforeCreate({ data: step, props: { isRoot: true } }),
      ).resolves.toMatchObject({ createBy: { data: step } });
    }
  });

  /*
   * The steps an update writes, read as it writes them
   * (findRowsAndHoldUpdateToThem): handed the update itself, so it is held
   * to the steps checked - never a read of its query of its own.
   */
  type StepReads = {
    held: jest.Spied<
      typeof PublicNoteApprovalStepService.findRowsAndHoldUpdateToThem
    >;
    find: jest.Spied<typeof PublicNoteApprovalStepService.findBy>;
  };

  function stepsOfUpdate(steps: Array<PublicNoteApprovalStep>): StepReads {
    return {
      held: jest
        .spyOn(PublicNoteApprovalStepService, "findRowsAndHoldUpdateToThem")
        .mockResolvedValue(steps),
      find: jest.spyOn(PublicNoteApprovalStepService, "findBy"),
    };
  }

  function stepUpdate(data: JSONObject): UpdateBy<PublicNoteApprovalStep> {
    return {
      query: { _id: "s1" },
      data: data as never,
      props: { isRoot: true },
      limit: 1,
      skip: 0,
    } as UpdateBy<PublicNoteApprovalStep>;
  }

  test("an update that takes everybody off a step is refused", async () => {
    passReferences();
    stepsOfUpdate([storedStep({ id: "s1", users: [ALICE] })]);

    const refusal: Error = await refusalOf(() => {
      return hooks.onBeforeUpdate(stepUpdate({ approverUsers: [] }));
    });

    expect(refusal.message).toBe(
      PublicNoteApprovalPolicyMessages.stepNeedsApprover,
    );
  });

  test("an update that takes the people off a step its team still approves is fine", async () => {
    passReferences();
    stepsOfUpdate([storedStep({ id: "s1", users: [ALICE], teams: [TEAM] })]);

    await expect(
      hooks.onBeforeUpdate(stepUpdate({ approverUsers: [] })),
    ).resolves.toBeTruthy();
  });

  test("the steps checked are the steps the update writes, and it is held to them", async () => {
    passReferences();
    const reads: StepReads = stepsOfUpdate([
      storedStep({ id: "s1", users: [ALICE], teams: [TEAM] }),
    ]);
    const updateBy: UpdateBy<PublicNoteApprovalStep> = stepUpdate({
      approverTeams: [],
    });

    await hooks.onBeforeUpdate(updateBy);

    expect(reads.held).toHaveBeenCalledTimes(1);
    expect(reads.held.mock.calls[0]![0]).toBe(updateBy);
    expect(reads.held.mock.calls[0]![1]).toEqual({
      _id: true,
      approverUsers: { _id: true },
      approverTeams: { _id: true },
    });
    expect(reads.find).not.toHaveBeenCalled();
  });

  test("every step an update writes names somebody once it is written, or none is written", async () => {
    passReferences();
    stepsOfUpdate([
      storedStep({ id: "s1", users: [ALICE], teams: [TEAM] }),
      storedStep({ id: "s2", users: [ALICE] }),
    ]);

    // Taking the people off leaves s1 its team, but leaves s2 nobody.
    const refusal: Error = await refusalOf(() => {
      return hooks.onBeforeUpdate(stepUpdate({ approverUsers: [] }));
    });

    expect(refusal.message).toBe(
      PublicNoteApprovalPolicyMessages.stepNeedsApprover,
    );
  });

  test("an update of anything else reads nothing", async () => {
    passReferences();
    const reads: StepReads = stepsOfUpdate([]);

    await hooks.onBeforeUpdate(stepUpdate({ name: "Legal" }));

    expect(reads.held).not.toHaveBeenCalled();
    expect(reads.find).not.toHaveBeenCalled();
  });

  function deleting(eventType: PublicNoteApprovalEventType): void {
    const step: PublicNoteApprovalStep = new PublicNoteApprovalStep();
    step._id = "s1";
    step.projectId = PROJECT_ID;
    step.eventType = eventType;

    getJestSpyOn(
      PublicNoteApprovalStepService,
      "findRowsAndHoldDeleteToThem",
    ).mockResolvedValue([step] as never);
  }

  const deleteBy: DeleteBy<PublicNoteApprovalStep> = {
    query: { _id: "s1" },
    props: { isRoot: true },
    limit: 1,
    skip: 0,
  } as DeleteBy<PublicNoteApprovalStep>;

  test("while approval is on, its last step of the kind stays", async () => {
    deleting(PublicNoteApprovalEventType.Incident);
    getJestSpyOn(PublicNoteApprovalPolicy, "isRequired").mockResolvedValue(
      true,
    );
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      rule({ id: "s1", userIds: [ALICE] }),
    ]);

    const refusal: Error = await refusalOf(() => {
      return hooks.onBeforeDelete(deleteBy);
    });

    expect(refusal).toBeInstanceOf(BadDataException);
    expect(refusal.message).toBe(
      PublicNoteApprovalPolicyMessages.lastStepWhileOn,
    );
  });

  test("a step with another left, or while approval is off, is deleted", async () => {
    deleting(PublicNoteApprovalEventType.Incident);
    getJestSpyOn(PublicNoteApprovalPolicy, "isRequired").mockResolvedValue(
      true,
    );
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      rule({ id: "s1", userIds: [ALICE] }),
      rule({ id: "s2", teamIds: [TEAM] }),
    ]);

    await expect(hooks.onBeforeDelete(deleteBy)).resolves.toMatchObject({
      deleteBy,
    });

    jest.restoreAllMocks();
    deleting(PublicNoteApprovalEventType.ScheduledMaintenance);
    getJestSpyOn(PublicNoteApprovalPolicy, "isRequired").mockResolvedValue(
      false,
    );
    const getSteps: jest.Spied<typeof PublicNoteApprovalPolicy.getSteps> = jest
      .spyOn(PublicNoteApprovalPolicy, "getSteps")
      .mockResolvedValue([]);

    await expect(hooks.onBeforeDelete(deleteBy)).resolves.toMatchObject({
      deleteBy,
    });
    expect(getSteps).not.toHaveBeenCalled();
  });
});

describe("ProjectService: turning public note approval on", () => {
  interface TurnOnCheck {
    assertPublicNoteApprovalCanTurnOn: (
      updateBy: UpdateBy<Project>,
    ) => Promise<void>;
  }

  const check: TurnOnCheck = ProjectService as unknown as TurnOnCheck;

  function projectUpdate(data: JSONObject): UpdateBy<Project> {
    return {
      query: { _id: PROJECT_ID.toString() },
      data: data as never,
      props: { isRoot: true },
      limit: 1,
      skip: 0,
    } as UpdateBy<Project>;
  }

  type ProjectReads = {
    held: jest.Spied<typeof ProjectService.findRowsAndHoldUpdateToThem>;
    find: jest.Spied<typeof ProjectService.findBy>;
  };

  function projectsOfUpdate(ids: Array<ObjectID>): ProjectReads {
    return {
      held: jest
        .spyOn(ProjectService, "findRowsAndHoldUpdateToThem")
        .mockResolvedValue(
          ids.map((id: ObjectID): Project => {
            const project: Project = new Project();
            project._id = id.toString();
            return project;
          }),
        ),
      find: jest.spyOn(ProjectService, "findBy"),
    };
  }

  test("checks the projects the update writes, with the update held to them", async () => {
    const reads: ProjectReads = projectsOfUpdate([PROJECT_ID]);
    const assertCanTurnOn: jest.Spied<
      typeof PublicNoteApprovalPolicy.assertCanTurnOn
    > = jest
      .spyOn(PublicNoteApprovalPolicy, "assertCanTurnOn")
      .mockResolvedValue(undefined);
    const updateBy: UpdateBy<Project> = projectUpdate({
      requireApprovalForIncidentPublicNotes: true,
    });

    await check.assertPublicNoteApprovalCanTurnOn(updateBy);

    expect(reads.held).toHaveBeenCalledTimes(1);
    expect(reads.held.mock.calls[0]![0]).toBe(updateBy);
    expect(reads.held.mock.calls[0]![1]).toEqual({ _id: true });
    expect(reads.find).not.toHaveBeenCalled();
    expect(assertCanTurnOn).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID],
      written: {
        requireApprovalForIncidentPublicNotes: true,
        requireApprovalForScheduledMaintenancePublicNotes: undefined,
      },
    });
  });

  test("a project with nobody to approve is not turned on", async () => {
    projectsOfUpdate([PROJECT_ID]);
    getJestSpyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      rule({ id: "s1" }),
    ]);

    const refusal: Error = await refusalOf(() => {
      return check.assertPublicNoteApprovalCanTurnOn(
        projectUpdate({
          requireApprovalForScheduledMaintenancePublicNotes: true,
        }),
      );
    });

    expect(refusal).toBeInstanceOf(BadDataException);
    expect(refusal.message).toBe(
      PublicNoteApprovalPolicyMessages.noApproverToTurnOn(
        PublicNoteApprovalEventType.ScheduledMaintenance,
      ),
    );
  });

  test("a write that turns no switch on reads nothing", async () => {
    const reads: ProjectReads = projectsOfUpdate([PROJECT_ID]);
    const assertCanTurnOn: jest.Spied<
      typeof PublicNoteApprovalPolicy.assertCanTurnOn
    > = jest.spyOn(PublicNoteApprovalPolicy, "assertCanTurnOn");

    for (const data of [
      { name: "Renamed" },
      { requireApprovalForIncidentPublicNotes: false },
      { requireApprovalForScheduledMaintenancePublicNotes: false },
    ]) {
      await check.assertPublicNoteApprovalCanTurnOn(projectUpdate(data));
    }

    expect(reads.held).not.toHaveBeenCalled();
    expect(reads.find).not.toHaveBeenCalled();
    expect(assertCanTurnOn).not.toHaveBeenCalled();
  });
});
