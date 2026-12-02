import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentTemplate from "../../../Models/DatabaseModels/IncidentTemplate";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import CustomFieldMappingService from "../../../Server/Services/CustomFieldMappingService";
import IncidentCustomFieldService from "../../../Server/Services/IncidentCustomFieldService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import IncidentTemplateService from "../../../Server/Services/IncidentTemplateService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ProjectScopedReferenceValidator from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import { INCIDENT_DECLARED_BY_HAND_KEY } from "../../../Types/Incident/IncidentDeclaredByHandStart";
import { INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES } from "../../../Types/Incident/IncidentOnCallPolicyRequirement";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import FeedMarkdown from "../../../Utils/Markdown/FeedMarkdown";
import { StartingStage } from "../../../Utils/StartingStage";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

// Refusals below are deliberate; @CaptureSpan logs each stack.
jest.mock("../../../Server/Utils/Logger");

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const TEMPLATE_ID: string = "a2b2c3d4-0000-4000-8000-0000000000aa";

const CREATED_STATE: string = "c2000000-0000-4000-8000-000000000001";
const ACKNOWLEDGED_STATE: string = "c2000000-0000-4000-8000-000000000002";
const RESOLVED_STATE: string = "c2000000-0000-4000-8000-000000000003";

const POLICY_1: string = "e2000000-0000-4000-8000-000000000001";
const POLICY_2: string = "e2000000-0000-4000-8000-000000000002";

const MEMBER_PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: new ObjectID("55555555-5555-4555-8555-555555555555"),
};

type OnBeforeCreate = (
  createBy: CreateBy<Incident>,
) => Promise<OnCreate<Incident>>;

type OnBeforeProjectUpdate = (
  updateBy: UpdateBy<Project>,
) => Promise<OnUpdate<Project>>;

type OnBeforePolicyDelete = (
  deleteBy: DeleteBy<OnCallDutyPolicy>,
) => Promise<OnDelete<OnCallDutyPolicy>>;

type OnBeforePolicyUpdate = (
  updateBy: UpdateBy<OnCallDutyPolicy>,
) => Promise<OnUpdate<OnCallDutyPolicy>>;

function makeState(data: {
  id: string;
  order: number;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
}): IncidentState {
  const incidentState: IncidentState = new IncidentState();
  incidentState._id = data.id;
  incidentState.order = data.order;
  incidentState.isCreatedState = Boolean(data.isCreatedState);
  incidentState.isAcknowledgedState = Boolean(data.isAcknowledgedState);
  incidentState.isResolvedState = Boolean(data.isResolvedState);
  return incidentState;
}

function makePolicy(
  id: string,
  options?: { isArchived?: boolean | undefined },
): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = id;
  policy.id = new ObjectID(id);
  policy.projectId = PROJECT_ID;
  policy.isArchived = Boolean(options?.isArchived);
  return policy;
}

function newIncident(): Incident {
  const incident: Incident = new Incident();
  incident.title = "Checkout latency spike";
  incident.incidentSeverityId = new ObjectID(
    "d2000000-0000-4000-8000-000000000001",
  );
  return incident;
}

const BY_HAND: JSONObject = { [INCIDENT_DECLARED_BY_HAND_KEY]: true };

let projectStates: Array<IncidentState> = [];
let isRequireOnCallOn: boolean = true;
let isStartAcknowledgedOn: boolean = false;
let template: IncidentTemplate | null = null;
let counter: MockFunction;

async function declare(
  data: Incident,
  miscDataProps?: JSONObject | undefined,
): Promise<{ incident: Incident; startingStage: StartingStage }> {
  const onCreate: OnCreate<Incident> = await (
    IncidentService as unknown as { onBeforeCreate: OnBeforeCreate }
  ).onBeforeCreate({
    data: data,
    props: MEMBER_PROPS,
    ...(miscDataProps ? { miscDataProps: miscDataProps } : {}),
  });

  return {
    incident: onCreate.createBy.data,
    startingStage: (onCreate.carryForward as { startingStage: StartingStage })
      .startingStage,
  };
}

beforeEach(() => {
  projectStates = [
    makeState({ id: CREATED_STATE, order: 1, isCreatedState: true }),
    makeState({ id: ACKNOWLEDGED_STATE, order: 2, isAcknowledgedState: true }),
    makeState({ id: RESOLVED_STATE, order: 3, isResolvedState: true }),
  ];
  isRequireOnCallOn = true;
  isStartAcknowledgedOn = false;
  template = null;

  jest.spyOn(IncidentStateService, "findOneBy").mockImplementation((() => {
    return Promise.resolve(
      projectStates.find((row: IncidentState): boolean => {
        return row.isCreatedState === true;
      }) || null,
    );
  }) as never);

  jest
    .spyOn(IncidentStateService, "getAllIncidentStates")
    .mockImplementation((() => {
      return Promise.resolve(projectStates);
    }) as never);

  jest.spyOn(ProjectService, "findOneById").mockImplementation((() => {
    const project: Project = new Project();
    project._id = PROJECT_ID.toString();
    project.requireOnCallPolicyWhenDeclaringIncident = isRequireOnCallOn;
    project.startIncidentsDeclaredByHandAcknowledged = isStartAcknowledgedOn;
    return Promise.resolve(project);
  }) as never);

  counter = getJestMockFunction();
  counter.mockResolvedValue({ counter: 42, prefix: "INC-" } as never);
  jest
    .spyOn(ProjectService, "incrementAndGetIncidentCounter")
    .mockImplementation(counter as never);

  jest
    .spyOn(ProjectScopedReferenceValidator, "validateReferencesBelongToProject")
    .mockResolvedValue(undefined as never);

  jest.spyOn(IncidentTemplateService, "findOneBy").mockImplementation((() => {
    return Promise.resolve(template);
  }) as never);

  jest
    .spyOn(IncidentCustomFieldService, "findBy")
    .mockResolvedValue([] as never);
  jest
    .spyOn(CustomFieldMappingService, "applyMappingsToCreate")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(UserService, "getUserMarkdownString")
    .mockResolvedValue(FeedMarkdown.asMarkdown("Test User") as never);
  jest
    .spyOn(
      IncidentService as unknown as {
        checkRecordsNamedSoFar: () => Promise<void>;
      },
      "checkRecordsNamedSoFar",
    )
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IncidentService.onBeforeCreate with requireOnCallPolicyWhenDeclaringIncident", () => {
  test("refuses an open incident declared by hand with no on-call policy, before incrementing the counter", async () => {
    await expect(declare(newIncident(), BY_HAND)).rejects.toThrow(
      new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy,
      ),
    );
    expect(counter).not.toHaveBeenCalled();
  });

  test("refuses even when startIncidentsDeclaredByHandAcknowledged is also enabled", async () => {
    isStartAcknowledgedOn = true;

    await expect(declare(newIncident(), BY_HAND)).rejects.toThrow(
      new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy,
      ),
    );
    expect(counter).not.toHaveBeenCalled();
  });

  test("allows an open incident declared by hand when an on-call policy is picked", async () => {
    const incident: Incident = newIncident();
    incident.onCallDutyPolicies = [makePolicy(POLICY_1)];

    const result: { incident: Incident; startingStage: StartingStage } =
      await declare(incident, BY_HAND);

    expect(result.startingStage).toBe(StartingStage.Open);
    expect(result.incident.currentIncidentStateId?.toString()).toBe(
      CREATED_STATE,
    );
    expect(counter).toHaveBeenCalledTimes(1);
  });

  test("allows an open incident declared by hand when its template supplies an on-call policy", async () => {
    template = new IncidentTemplate();
    template._id = TEMPLATE_ID;
    template.projectId = PROJECT_ID;
    template.onCallDutyPolicies = [makePolicy(POLICY_1)];

    const incident: Incident = newIncident();
    incident.createdIncidentTemplateId = TEMPLATE_ID;

    const result: { incident: Incident; startingStage: StartingStage } =
      await declare(incident, BY_HAND);

    expect(result.startingStage).toBe(StartingStage.Open);
    expect(counter).toHaveBeenCalledTimes(1);
  });

  test("allows declaring an already acknowledged or resolved incident by hand without an on-call policy", async () => {
    const acknowledged: Incident = newIncident();
    acknowledged.currentIncidentStateId = new ObjectID(ACKNOWLEDGED_STATE);

    const ackResult: { incident: Incident; startingStage: StartingStage } =
      await declare(acknowledged, BY_HAND);
    expect(ackResult.startingStage).toBe(StartingStage.Acknowledged);

    const resolved: Incident = newIncident();
    resolved.currentIncidentStateId = new ObjectID(RESOLVED_STATE);

    const resolvedResult: { incident: Incident; startingStage: StartingStage } =
      await declare(resolved, BY_HAND);
    expect(resolvedResult.startingStage).toBe(StartingStage.Resolved);
  });

  test("allows declaring from a template that starts resolved without an on-call policy", async () => {
    template = new IncidentTemplate();
    template._id = TEMPLATE_ID;
    template.projectId = PROJECT_ID;
    template.initialIncidentStateId = new ObjectID(RESOLVED_STATE);

    const incident: Incident = newIncident();
    incident.createdIncidentTemplateId = TEMPLATE_ID;

    const result: { incident: Incident; startingStage: StartingStage } =
      await declare(incident, BY_HAND);

    expect(result.startingStage).toBe(StartingStage.Resolved);
  });

  test("never blocks incidents not declared by hand (API, monitors, rules, workflows)", async () => {
    const result: { incident: Incident; startingStage: StartingStage } =
      await declare(newIncident());

    expect(result.startingStage).toBe(StartingStage.Open);
    expect(counter).toHaveBeenCalledTimes(1);
  });

  test("allows declaring without an on-call policy when the project switch is off", async () => {
    isRequireOnCallOn = false;

    const result: { incident: Incident; startingStage: StartingStage } =
      await declare(newIncident(), BY_HAND);

    expect(result.startingStage).toBe(StartingStage.Open);
  });
});

describe("ProjectService.onBeforeUpdate guard for requireOnCallPolicyWhenDeclaringIncident", () => {
  const runProjectUpdate: (
    data: Partial<Project>,
  ) => Promise<OnUpdate<Project>> = async (
    data: Partial<Project>,
  ): Promise<OnUpdate<Project>> => {
    const targetProject: Project = new Project();
    targetProject.id = PROJECT_ID;
    targetProject._id = PROJECT_ID.toString();

    jest
      .spyOn(
        ProjectService as unknown as {
          findRowsAndHoldUpdateToThem: () => Promise<Array<Project>>;
        },
        "findRowsAndHoldUpdateToThem",
      )
      .mockResolvedValue([targetProject]);

    return await (
      ProjectService as unknown as { onBeforeUpdate: OnBeforeProjectUpdate }
    ).onBeforeUpdate({
      query: { _id: PROJECT_ID },
      data: data as never,
      limit: 1,
      skip: 0,
      props: { isRoot: true },
    });
  };

  test("refuses turning the switch on when the project has no active on-call policies", async () => {
    jest
      .spyOn(OnCallDutyPolicyService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));

    await expect(
      runProjectUpdate({ requireOnCallPolicyWhenDeclaringIncident: true }),
    ).rejects.toThrow(
      new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.noActivePolicyToTurnOn,
      ),
    );
  });

  test("allows turning the switch on when the project has at least one active policy", async () => {
    jest
      .spyOn(OnCallDutyPolicyService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));

    await expect(
      runProjectUpdate({ requireOnCallPolicyWhenDeclaringIncident: true }),
    ).resolves.toBeDefined();
  });

  test("allows turning the switch off even when there are no active policies", async () => {
    const countSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      OnCallDutyPolicyService,
      "countBy",
    );

    await expect(
      runProjectUpdate({ requireOnCallPolicyWhenDeclaringIncident: false }),
    ).resolves.toBeDefined();
    expect(countSpy).not.toHaveBeenCalled();
  });
});

describe("OnCallDutyPolicyService guards while requireOnCallPolicyWhenDeclaringIncident is on", () => {
  test("refuses deleting the last active policy before archiving its workspace channels", async () => {
    const activePolicy: OnCallDutyPolicy = makePolicy(POLICY_1);
    jest
      .spyOn(
        OnCallDutyPolicyService as unknown as {
          findOneRowAndHoldDeleteToIt: () => Promise<{
            row: OnCallDutyPolicy | null;
            deletesMore: boolean;
          }>;
        },
        "findOneRowAndHoldDeleteToIt",
      )
      .mockResolvedValue({ row: activePolicy, deletesMore: false });

    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockResolvedValue([activePolicy]);

    const archiveChannelsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      WorkspaceNotificationRuleService,
      "archiveWorkspaceChannels",
    );

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeDelete: OnBeforePolicyDelete;
        }
      ).onBeforeDelete({
        query: { _id: new ObjectID(POLICY_1) },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      }),
    ).rejects.toThrow(
      new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn,
      ),
    );

    expect(archiveChannelsSpy).not.toHaveBeenCalled();
  });

  test("allows deleting a policy when another active policy remains", async () => {
    const policy1: OnCallDutyPolicy = makePolicy(POLICY_1);
    const policy2: OnCallDutyPolicy = makePolicy(POLICY_2);

    jest
      .spyOn(
        OnCallDutyPolicyService as unknown as {
          findOneRowAndHoldDeleteToIt: () => Promise<{
            row: OnCallDutyPolicy | null;
            deletesMore: boolean;
          }>;
        },
        "findOneRowAndHoldDeleteToIt",
      )
      .mockResolvedValue({ row: policy1, deletesMore: false });

    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockResolvedValue([policy1, policy2]);

    jest
      .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
      .mockResolvedValue(undefined as never);

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeDelete: OnBeforePolicyDelete;
        }
      ).onBeforeDelete({
        query: { _id: new ObjectID(POLICY_1) },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      }),
    ).resolves.toBeDefined();
  });

  test("allows deleting an already archived policy without querying remaining policies", async () => {
    const archivedPolicy: OnCallDutyPolicy = makePolicy(POLICY_1, {
      isArchived: true,
    });

    jest
      .spyOn(
        OnCallDutyPolicyService as unknown as {
          findOneRowAndHoldDeleteToIt: () => Promise<{
            row: OnCallDutyPolicy | null;
            deletesMore: boolean;
          }>;
        },
        "findOneRowAndHoldDeleteToIt",
      )
      .mockResolvedValue({ row: archivedPolicy, deletesMore: false });

    const findBySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      OnCallDutyPolicyService,
      "findBy",
    );

    jest
      .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
      .mockResolvedValue(undefined as never);

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeDelete: OnBeforePolicyDelete;
        }
      ).onBeforeDelete({
        query: { _id: new ObjectID(POLICY_1) },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      }),
    ).resolves.toBeDefined();
    expect(findBySpy).not.toHaveBeenCalled();
  });

  test("refuses bulk deleting all active policies while switch is on", async () => {
    const policy1: OnCallDutyPolicy = makePolicy(POLICY_1);
    const policy2: OnCallDutyPolicy = makePolicy(POLICY_2);

    jest
      .spyOn(
        OnCallDutyPolicyService as unknown as {
          findRowsAndHoldDeleteToThem: () => Promise<Array<OnCallDutyPolicy>>;
        },
        "findRowsAndHoldDeleteToThem",
      )
      .mockResolvedValue([policy1, policy2]);

    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockResolvedValue([policy1, policy2]);

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeDelete: OnBeforePolicyDelete;
        }
      ).onBeforeDelete({
        query: { projectId: PROJECT_ID },
        limit: 10,
        skip: 0,
        props: { isRoot: true },
      }),
    ).rejects.toThrow(
      new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn,
      ),
    );
  });

  test("refuses archiving the last active policy while switch is on", async () => {
    const policy1: OnCallDutyPolicy = makePolicy(POLICY_1);

    jest
      .spyOn(
        OnCallDutyPolicyService as unknown as {
          findRowsAndHoldUpdateToThem: () => Promise<Array<OnCallDutyPolicy>>;
        },
        "findRowsAndHoldUpdateToThem",
      )
      .mockResolvedValue([policy1]);

    jest.spyOn(OnCallDutyPolicyService, "findBy").mockResolvedValue([policy1]);

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeUpdate: OnBeforePolicyUpdate;
        }
      ).onBeforeUpdate({
        query: { _id: new ObjectID(POLICY_1) },
        data: { isArchived: true },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      }),
    ).rejects.toThrow(
      new BadDataException(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn,
      ),
    );
  });

  test("allows archiving a policy when another active policy remains or when switch is off", async () => {
    const policy1: OnCallDutyPolicy = makePolicy(POLICY_1);
    const policy2: OnCallDutyPolicy = makePolicy(POLICY_2);

    jest
      .spyOn(
        OnCallDutyPolicyService as unknown as {
          findRowsAndHoldUpdateToThem: () => Promise<Array<OnCallDutyPolicy>>;
        },
        "findRowsAndHoldUpdateToThem",
      )
      .mockResolvedValue([policy1]);

    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockResolvedValue([policy1, policy2]);

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeUpdate: OnBeforePolicyUpdate;
        }
      ).onBeforeUpdate({
        query: { _id: new ObjectID(POLICY_1) },
        data: { isArchived: true },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      }),
    ).resolves.toBeDefined();

    isRequireOnCallOn = false;
    jest.spyOn(OnCallDutyPolicyService, "findBy").mockResolvedValue([policy1]);

    await expect(
      (
        OnCallDutyPolicyService as unknown as {
          onBeforeUpdate: OnBeforePolicyUpdate;
        }
      ).onBeforeUpdate({
        query: { _id: new ObjectID(POLICY_1) },
        data: { isArchived: true },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      }),
    ).resolves.toBeDefined();
  });
});
