import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Who hears that an incident reported through a form was created.
 *
 * A form hands its template's owners to IncidentService.create, and the
 * create's own onCreateSuccess chain adds them - after its first state,
 * before the incident's Slack / Microsoft Teams channels are opened (so
 * its notification rules see them), and after the submitter has their
 * answer. The
 * owners' "Incident Created" notification is sent by a job
 * (IncidentOwner:SendCreatedResourceEmail) that runs every minute and takes
 * every incident not yet marked as notified. Had it taken the form's
 * incident in between, it would have found no owners, told the project's
 * owners instead and marked the incident done - and the template's owners,
 * the people the report is meant to reach, would have heard nothing ("owner
 * added" is off by default).
 *
 * This drives the real submitPublicForm, the real IncidentService
 * onBeforeCreate and onCreateSuccess chain and the real owner assignment,
 * with the incident table kept in memory and the chain's first state - the
 * step before its owners - held open for as long as a test likes. Where
 * the job would look, it looks with the job's own query.
 */

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import Incident from "../../../Models/DatabaseModels/Incident";
import Form from "../../../Models/DatabaseModels/Form";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentTemplate from "../../../Models/DatabaseModels/IncidentTemplate";
import IncidentTemplateOwnerUser from "../../../Models/DatabaseModels/IncidentTemplateOwnerUser";
import FormRateLimit from "../../../Server/Middleware/FormRateLimit";
import AutoRemediationRuleEngineService from "../../../Server/Services/AutoRemediationRuleEngineService";
import CustomFieldMappingService from "../../../Server/Services/CustomFieldMappingService";
import IncidentCustomFieldService from "../../../Server/Services/IncidentCustomFieldService";
import FormService from "../../../Server/Services/FormService";
import FormSubmissionService from "../../../Server/Services/FormSubmissionService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentInternalNoteService from "../../../Server/Services/IncidentInternalNoteService";
import IncidentLabelRuleEngineService from "../../../Server/Services/IncidentLabelRuleEngineService";
import IncidentOnCallRuleEngineService from "../../../Server/Services/IncidentOnCallRuleEngineService";
import IncidentOwnerRuleEngineService from "../../../Server/Services/IncidentOwnerRuleEngineService";
import IncidentOwnerTeamService from "../../../Server/Services/IncidentOwnerTeamService";
import IncidentOwnerUserService from "../../../Server/Services/IncidentOwnerUserService";
import IncidentPrivacyRuleEngineService from "../../../Server/Services/IncidentPrivacyRuleEngineService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../Server/Services/IncidentSlaService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import { StartingStage } from "../../../Utils/StartingStage";
import IncidentTemplateOwnerTeamService from "../../../Server/Services/IncidentTemplateOwnerTeamService";
import IncidentTemplateOwnerUserService from "../../../Server/Services/IncidentTemplateOwnerUserService";
import IncidentTemplateService from "../../../Server/Services/IncidentTemplateService";
import ProjectService from "../../../Server/Services/ProjectService";
import RunbookRuleEngineService from "../../../Server/Services/RunbookRuleEngineService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import UserService from "../../../Server/Services/UserService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import UpdateByID from "../../../Server/Types/Database/UpdateByID";
import AIIncidentInvestigationRunner from "../../../Server/Utils/AI/SRE/IncidentInvestigationRunner";
import CaptchaUtil from "../../../Server/Utils/Captcha";
import ProjectScopedReferenceValidator from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import ProductAnalytics from "../../../Server/Utils/ProductAnalytics";
import CreatedNotificationHold from "../../../Server/Utils/Notification/CreatedNotificationHold";
import { FormFieldSource } from "../../../Types/Form/FormField";
import { PublicFormSubmissionResult } from "../../../Types/Form/FormPublic";
import FormTargetType from "../../../Types/Form/FormTargetType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import Label from "../../../Models/DatabaseModels/Label";
import DatabaseService from "../../../Server/Services/DatabaseService";
import CreateScopeException from "../../../Server/Types/Database/Permissions/CreateScopeException";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import OwnerRuleAssignment from "../../../Server/Utils/Rules/OwnerRuleAssignment";

import FeedMarkdown from "../../../Utils/Markdown/FeedMarkdown";
import { useInMemoryOwnerNotificationDeliveries } from "../../Helpers/InMemoryOwnerNotificationDeliveries";
type OnBeforeCreate = (
  createBy: CreateBy<Incident>,
) => Promise<OnCreate<Incident>>;

type OnCreateSuccess = (
  onCreate: OnCreate<Incident>,
  createdItem: Incident,
) => Promise<Incident>;

const PROJECT_ID: ObjectID = new ObjectID(
  "5d7f3c0a-4c55-4d3e-9a3e-2d4a7d1c9f01",
);
const FORM_ID: string = "a1b2c3d4-0000-4000-8000-0000000000f1";
const SHARE_KEY: string = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
const FORM_SEVERITY_ID: string = "b0000000-0000-4000-8000-0000000000f1";
const TEMPLATE_ID: string = "c0000000-0000-4000-8000-0000000000f1";
const TEMPLATE_STATE_ID: string = "d0000000-0000-4000-8000-0000000000f1";
const INCIDENT_ID: string = "e0000000-0000-4000-8000-0000000000f1";
const TEMPLATE_OWNER_ID: string = "f0000000-0000-4000-8000-0000000000a1";
const DECLARING_USER_ID: string = "f0000000-0000-4000-8000-0000000000c1";

// The column of the incident table the job reads, by incident id.
let isOwnerNotified: Map<string, boolean>;
// And when its hold began, while it is held (createdNotificationHeldAt).
let heldSince: Map<string, Date | null>;
// The incident's owner users, as their rows are written.
let ownerUserIds: Array<string>;
let templateOwners: Array<IncidentTemplateOwnerUser>;
let firstStateStarted: boolean;
let finishFirstState: () => void;
let ownerRulesApplied: boolean;

// A form that asks for a title only, declaring from a template.
function buildForm(): Form {
  const form: Form = new Form();
  form._id = FORM_ID;
  form.projectId = PROJECT_ID;
  form.name = "Report a Problem";
  form.isEnabled = true;
  form.shareKey = new ObjectID(SHARE_KEY);
  form.targetType = FormTargetType.Incident;
  form.fields = [
    {
      id: "title",
      source: FormFieldSource.TargetField,
      targetField: "title",
      label: "Title",
      isRequired: true,
    },
  ];
  form.targetSettings = {
    incidentSeverityId: FORM_SEVERITY_ID,
    incidentTemplateId: TEMPLATE_ID,
  };
  form.ipWhitelist = "";
  return form;
}

function templateOwner(userId: string): IncidentTemplateOwnerUser {
  const owner: IncidentTemplateOwnerUser = new IncidentTemplateOwnerUser();
  owner.userId = new ObjectID(userId);
  return owner;
}

/*
 * The incidents the job takes on a run once they were created a minute ago:
 * exactly those whose flag is false - the column's default, for an incident
 * written without it - and those held too long, which none here is (see the
 * job's read, pinned below).
 */
function incidentsTheJobWouldTake(): Array<string> {
  return Array.from(isOwnerNotified.entries())
    .filter(([, notified]: [string, boolean]): boolean => {
      return !notified;
    })
    .map(([id]: [string, boolean]): string => {
      return id;
    });
}

// The chain runs after the create returns: wait for it to get somewhere.
async function waitUntil(condition: () => boolean): Promise<void> {
  for (let attempt: number = 0; attempt < 200; attempt++) {
    if (condition()) {
      return;
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }

  throw new Error("The onCreateSuccess chain did not get there.");
}

function submit(): Promise<PublicFormSubmissionResult> {
  return FormService.submitPublicForm({
    shareKey: SHARE_KEY,
    request: { data: { answers: { title: "Checkout is down" } } },
    clientIp: "203.0.113.7",
  });
}

beforeEach(() => {
  /*
   * Whom the Created job tells is written down before it takes the record,
   * and each owner told through it (OwnerNotificationDeliveries, #8199).
   */
  useInMemoryOwnerNotificationDeliveries();
  isOwnerNotified = new Map<string, boolean>();
  heldSince = new Map<string, Date | null>();
  ownerUserIds = [];
  templateOwners = [templateOwner(TEMPLATE_OWNER_ID)];
  firstStateStarted = false;
  finishFirstState = (): void => {};
  ownerRulesApplied = false;

  // What submitPublicForm reads and writes.
  jest.spyOn(FormService, "findOneBy").mockResolvedValue(buildForm() as never);
  jest.spyOn(FormService, "isProjectOnPlan").mockResolvedValue(true as never);
  // The form's severity exists in its project.
  jest
    .spyOn(IncidentSeverityService, "findOneBy")
    .mockImplementation((async (): Promise<IncidentSeverity> => {
      const severity: IncidentSeverity = new IncidentSeverity();
      severity._id = FORM_SEVERITY_ID;
      return severity;
    }) as never);
  jest.spyOn(CaptchaUtil, "isCaptchaEnabled").mockReturnValue(false);
  jest
    .spyOn(FormRateLimit, "reserveFormSubmission")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(IncidentCustomFieldService, "findBy")
    .mockResolvedValue([] as never);
  jest
    .spyOn(IncidentTemplateOwnerUserService, "findBy")
    .mockImplementation((async (): Promise<
      Array<IncidentTemplateOwnerUser>
    > => {
      return templateOwners;
    }) as never);
  jest
    .spyOn(IncidentTemplateOwnerTeamService, "findBy")
    .mockResolvedValue([] as never);
  jest
    .spyOn(FormSubmissionService, "create")
    .mockImplementation((async (createBy: { data: unknown }) => {
      return createBy.data;
    }) as never);
  jest
    .spyOn(IncidentInternalNoteService, "create")
    .mockImplementation((async (createBy: { data: unknown }) => {
      return createBy.data;
    }) as never);

  // What the real IncidentService.onBeforeCreate reads.
  const template: IncidentTemplate = new IncidentTemplate();
  template._id = TEMPLATE_ID;
  template.initialIncidentStateId = new ObjectID(TEMPLATE_STATE_ID);

  jest
    .spyOn(IncidentTemplateService, "findOneBy")
    .mockResolvedValue(template as never);
  jest
    .spyOn(IncidentStateService, "findOneBy")
    .mockImplementation((async (findBy: {
      query: Record<string, unknown>;
    }): Promise<IncidentState> => {
      const state: IncidentState = new IncidentState();
      state._id =
        findBy.query["isCreatedState"] === true
          ? "d0000000-0000-4000-8000-0000000000aa"
          : String(findBy.query["_id"]);
      return state;
    }) as never);
  /*
   * Where the template's state sits among the project's states: open, so
   * the incident sets off what any new one does (StartingStage has its own
   * suite, CreatedClosedNoAutomations).
   */
  jest.spyOn(IncidentStateService, "getStartingState").mockResolvedValue({
    stage: StartingStage.Open,
    flaggedResolved: false,
  } as never);
  jest
    .spyOn(ProjectScopedReferenceValidator, "validateReferencesBelongToProject")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ProjectService, "incrementAndGetIncidentCounter")
    .mockResolvedValue({ counter: 7, prefix: "INC-" } as never);
  jest
    .spyOn(CustomFieldMappingService, "applyMappingsToCreate")
    .mockResolvedValue(undefined as never);

  /*
   * The create, as DatabaseService runs it: the real hook, the row written
   * - with the flag as the hook left it, false when it set none - and the
   * real onCreateSuccess, whose chain runs on after the create returns.
   */
  jest.spyOn(IncidentService, "create").mockImplementation((async (
    createBy: CreateBy<Incident>,
  ): Promise<Incident> => {
    const service: {
      onBeforeCreate: OnBeforeCreate;
      onCreateSuccess: OnCreateSuccess;
    } = IncidentService as unknown as {
      onBeforeCreate: OnBeforeCreate;
      onCreateSuccess: OnCreateSuccess;
    };

    const onCreate: OnCreate<Incident> = await service.onBeforeCreate(createBy);

    const incident: Incident = onCreate.createBy.data;
    incident._id = INCIDENT_ID;
    incident.incidentNumber = 7;
    incident.incidentNumberWithPrefix = "INC-7";

    isOwnerNotified.set(
      INCIDENT_ID,
      incident.isOwnerNotifiedOfResourceCreation === true,
    );
    heldSince.set(
      INCIDENT_ID,
      incident.createdNotificationHeldAt instanceof Date
        ? new Date(incident.createdNotificationHeldAt.getTime())
        : null,
    );

    return await service.onCreateSuccess(onCreate, incident);
  }) as never);

  // No plain update writes the flag: the release is a compare-and-set.
  jest.spyOn(IncidentService, "updateOneById").mockImplementation((async (
    updateBy: UpdateByID<Incident>,
  ): Promise<void> => {
    if ("isOwnerNotifiedOfResourceCreation" in (updateBy.data as JSONObject)) {
      throw new Error("The flag is written by a compare-and-set.");
    }
  }) as never);

  /*
   * The chain's release of the hold, on the same row: written only while
   * the row holds what the release expects, as the database writes it.
   */
  jest
    .spyOn(IncidentService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: JSONObject;
      expectedData: JSONObject;
    }): Promise<boolean> => {
      const id: string = input.id.toString();
      const stored: Record<string, unknown> = {
        isOwnerNotifiedOfResourceCreation: isOwnerNotified.get(id),
        createdNotificationHeldAt: heldSince.get(id) || null,
      };

      const isAsExpected: boolean = Object.entries(input.expectedData).every(
        ([column, expected]: [string, unknown]): boolean => {
          const value: unknown = stored[column];

          return value instanceof Date && expected instanceof Date
            ? value.getTime() === expected.getTime()
            : value === expected;
        },
      );

      if (!isOwnerNotified.has(id) || !isAsExpected) {
        return false;
      }

      isOwnerNotified.set(
        id,
        input.data["isOwnerNotifiedOfResourceCreation"] === true,
      );
      heldSince.set(
        id,
        (input.data["createdNotificationHeldAt"] as Date | null) || null,
      );

      return true;
    }) as never);

  // The chain, with the incident's Slack / Microsoft Teams step held open.
  jest.spyOn(ProductAnalytics, "captureForUser").mockImplementation((() => {
    // no analytics in tests
  }) as never);
  jest
    .spyOn(IncidentService, "findOneById")
    .mockResolvedValue(new Incident() as never);

  const service: Record<string, unknown> = IncidentService as unknown as Record<
    string,
    unknown
  >;

  // The chain's first state, before any owner it adds: held open as long as a test likes.
  jest
    .spyOn(
      service as Record<string, () => Promise<void>>,
      "handleIncidentStateChangeAsync",
    )
    .mockImplementation((): Promise<void> => {
      firstStateStarted = true;

      return new Promise<void>((resolve: () => void) => {
        finishFirstState = resolve;
      });
    });

  // No notification rule asks who owns an incident: nothing waits for its owners.
  jest
    .spyOn(WorkspaceNotificationRuleService, "hasRulesWithOwnerCondition")
    .mockResolvedValue(false as never);

  for (const method of [
    "createIncidentFeedAsync",
    "handleIncidentWorkspaceOperationsAsync",
    "handleMonitorStatusChangeAsync",
    "disableActiveMonitoringIfManualIncident",
    "refreshReminderSchedule",
    "executeOnCallDutyPoliciesAsync",
  ]) {
    jest
      .spyOn(service as Record<string, () => Promise<void>>, method)
      .mockResolvedValue(undefined as never);
  }

  jest
    .spyOn(IncidentPrivacyRuleEngineService, "applyRulesToIncident")
    .mockResolvedValue(false as never);
  jest
    .spyOn(IncidentOwnerRuleEngineService, "applyRulesToIncident")
    .mockImplementation((async (): Promise<void> => {
      ownerRulesApplied = true;
    }) as never);
  jest
    .spyOn(IncidentLabelRuleEngineService, "applyRulesToIncident")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(IncidentOnCallRuleEngineService, "applyRulesToIncident")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(RunbookRuleEngineService, "applyRulesToIncident")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(IncidentGroupingEngineService, "processIncident")
    .mockResolvedValue({} as never);
  jest
    .spyOn(IncidentSlaService, "createSlaForIncident")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(AIIncidentInvestigationRunner, "investigateNewIncident")
    .mockResolvedValue(false as never);
  jest
    .spyOn(AutoRemediationRuleEngineService, "applyRulesToIncident")
    .mockResolvedValue(undefined as never);

  // The owner rows: nobody owns the new incident yet.
  jest.spyOn(IncidentOwnerUserService, "findBy").mockResolvedValue([] as never);
  jest.spyOn(IncidentOwnerTeamService, "findBy").mockResolvedValue([] as never);
  jest
    .spyOn(TeamMemberService, "isUserMemberOfProject")
    .mockResolvedValue(true as never);
  jest
    .spyOn(IncidentOwnerUserService, "create")
    .mockImplementation((async (createBy: {
      data: IncidentOwnerUser;
    }): Promise<IncidentOwnerUser> => {
      ownerUserIds.push(createBy.data.userId!.toString());
      return createBy.data;
    }) as never);
  jest
    .spyOn(IncidentOwnerTeamService, "create")
    .mockImplementation((async (createBy: {
      data: IncidentOwnerTeam;
    }): Promise<IncidentOwnerTeam> => {
      return createBy.data;
    }) as never);
});

afterEach(() => {
  finishFirstState();
  jest.restoreAllMocks();
});

describe("the Incident Created notification of an incident reported through a form", () => {
  test("waits for the template's owners: the job cannot take the incident until they are its owners", async () => {
    const result: PublicFormSubmissionResult = await submit();

    // The submitter has their answer; the chain has not added its owners yet.
    expect(result.reference).toBe("INC-7");
    await waitUntil((): boolean => {
      return firstStateStarted;
    });

    // A run of the job now finds nothing to notify, rather than no owners.
    expect(ownerUserIds).toEqual([]);
    expect(incidentsTheJobWouldTake()).toEqual([]);

    finishFirstState();
    await waitUntil((): boolean => {
      return incidentsTheJobWouldTake().length > 0;
    });

    // Its next run takes the incident, whose owners are the template's now - and the owner rules'.
    expect(ownerRulesApplied).toBe(true);
    expect(ownerUserIds).toEqual([TEMPLATE_OWNER_ID]);
    expect(incidentsTheJobWouldTake()).toEqual([INCIDENT_ID]);
  });

  /*
   * With no owners named, it is held all the same (#7210): the project's
   * owner rules, further down the chain, may add some. Once they have run,
   * the job takes the incident on its next run and, should it find no
   * owners, tells the project's owners - as it does for every incident
   * nobody owns.
   */
  test("waits for the owner rules when the form's template names no owners", async () => {
    templateOwners = [];

    await submit();
    await waitUntil((): boolean => {
      return firstStateStarted;
    });

    expect(incidentsTheJobWouldTake()).toEqual([]);

    finishFirstState();
    await waitUntil((): boolean => {
      return incidentsTheJobWouldTake().length > 0;
    });

    expect(ownerRulesApplied).toBe(true);
    expect(ownerUserIds).toEqual([]);
    expect(incidentsTheJobWouldTake()).toEqual([INCIDENT_ID]);
    expect(
      IncidentService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledTimes(1);
    // Let go: its hold is over.
    expect(heldSince.get(INCIDENT_ID)).toBeNull();
  });

  /*
   * Misc data is whatever a request body says, so a dashboard declare that
   * asks for its template's owners to be notified changes nothing: its
   * create's hook holds it as it holds every create (#7210). Its declarer
   * is a project member, who may add the owners they pick.
   */
  test("a dashboard declare that asks for its template's owners to be notified is held as every create is", async () => {
    // The root cause names the declaring user.
    jest
      .spyOn(UserService, "getUserMarkdownString")
      .mockResolvedValue(FeedMarkdown.asMarkdown("Ada") as never);

    const incident: Incident = new Incident();
    incident.projectId = PROJECT_ID;
    incident.title = "Checkout is down";
    incident.incidentSeverityId = new ObjectID(FORM_SEVERITY_ID);
    incident.createdIncidentTemplateId = TEMPLATE_ID;

    const held: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CreatedNotificationHold,
      "hold",
    );
    const before: number = Date.now();

    const onCreate: OnCreate<Incident> = await (
      IncidentService as unknown as { onBeforeCreate: OnBeforeCreate }
    ).onBeforeCreate({
      data: incident,
      miscDataProps: {
        ownerUsers: [TEMPLATE_OWNER_ID],
        notifyOwners: true,
      },
      props: {
        tenantId: PROJECT_ID,
        userId: new ObjectID(DECLARING_USER_ID),
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            _type: "UserTenantAccessPermission",
            projectId: PROJECT_ID,
            permissions: [
              {
                _type: "UserPermission",
                permission: Permission.ProjectMember,
                labelIds: [],
                isBlockPermission: false,
              },
            ],
          } as UserTenantAccessPermission,
        },
      },
    });

    expect(onCreate.createBy.data.isOwnerNotifiedOfResourceCreation).toBe(true);
    expect(held).toHaveBeenCalledTimes(1);
    expect(held.mock.calls[0]![0]).toBe(onCreate.createBy);

    // When the hold began is written with it, so a hold nobody lets go ends by itself (#7571).
    const heldAt: Date | undefined =
      onCreate.createBy.data.createdNotificationHeldAt;

    expect(heldAt).toBeInstanceOf(Date);
    expect(heldAt!.getTime()).toBeGreaterThanOrEqual(before);
    expect(heldAt!.getTime()).toBeLessThanOrEqual(Date.now());
  });

  /*
   * A create that says it was notified already is written as it says, and
   * held by nobody: nothing ever marks it not notified, so the job never
   * takes it.
   */
  test("a create written as notified already is not held, and never let go", async () => {
    jest
      .spyOn(UserService, "getUserMarkdownString")
      .mockResolvedValue(FeedMarkdown.asMarkdown("Ada") as never);
    const held: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CreatedNotificationHold,
      "hold",
    );

    const incident: Incident = new Incident();
    incident.projectId = PROJECT_ID;
    incident.title = "Checkout is down";
    incident.incidentSeverityId = new ObjectID(FORM_SEVERITY_ID);
    incident.createdIncidentTemplateId = TEMPLATE_ID;
    incident.isOwnerNotifiedOfResourceCreation = true;
    // A hold of its caller's own, which would have the job take it once old enough: never written.
    incident.createdNotificationHeldAt = new Date("2026-11-01T00:00:00.000Z");

    await IncidentService.create({
      data: incident,
      props: { isRoot: true },
    });
    await waitUntil((): boolean => {
      return firstStateStarted;
    });
    finishFirstState();
    await waitUntil((): boolean => {
      return ownerRulesApplied;
    });
    // Anything the chain set off after its owner rules has had its turn.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    expect(held).not.toHaveBeenCalled();
    expect(incidentsTheJobWouldTake()).toEqual([]);
    expect(heldSince.get(INCIDENT_ID)).toBeNull();
    expect(
      IncidentService.compareAndSetColumnsByIdWithoutHooks,
    ).not.toHaveBeenCalled();
  });

  /*
   * What the hold relies on: the job takes the incidents not marked - a
   * minute after their create - and the holds that ran out, nothing else
   * (IncidentService.findCreatedNotificationsDue, reading the two queries
   * getCreatedNotificationsDueQueries gives - which the owner notification
   * jobs' dispatcher also looks for, #12153), each only as it read it
   * (takeCreatedNotification).
   */
  test("the job takes every incident not marked as notified, and the holds that ran out, each as it read it", () => {
    const read: (file: string) => string = (file: string): string => {
      return fs
        .readFileSync(path.join(__dirname, file), "utf8")
        .replace(/\s+/g, " ");
    };

    const job: string = read(
      "../../../../App/FeatureSet/Workers/Jobs/IncidentOwners/SendCreatedResourceNotification.ts",
    );
    const service: string = read("../../../Server/Services/IncidentService.ts");

    expect(job).toContain(
      "await IncidentService.findCreatedNotificationsDue({ now: OneUptimeDate.getCurrentDate(),",
    );
    expect(job).toContain(
      "await IncidentService.takeCreatedNotification(incident); if (!isTaken) { continue; }",
    );
    expect(job).not.toContain("IncidentService.findAllBy(");
    expect(service).toContain(
      "const [letGoQuery, heldTooLongQuery]: [Query<Model>, Query<Model>] = this.getCreatedNotificationsDueQueries(data.now); const letGo: Array<Model> = await this.findAllBy({ query: letGoQuery,",
    );
    expect(service).toContain(
      "const heldTooLong: Array<Model> = await this.findAllBy({ query: heldTooLongQuery,",
    );
    expect(service).toContain(
      "const due: CreatedNotificationsDue = CreatedNotificationHold.getDue(now); return [ { isOwnerNotifiedOfResourceCreation: false, createdAt: QueryHelper.lessThanEqualTo(due.createdBefore), }, { createdNotificationHeldAt: QueryHelper.lessThanEqualTo(due.heldBefore), }, ];",
    );
  });

  test("the two queries are the incidents not marked a minute after their create, and the holds that ran out - nothing else", () => {
    const now: Date = new Date("2026-03-01T12:00:00.000Z");
    const due: { createdBefore: Date; heldBefore: Date } =
      CreatedNotificationHold.getDue(now);

    // The one date a QueryHelper.lessThanEqualTo compares with, and how.
    const comparison: (operator: unknown) => {
      sql: string;
      value: unknown;
    } = (operator: unknown): { sql: string; value: unknown } => {
      const raw: {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      } = operator as {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      };
      const parameters: Array<[string, unknown]> = Object.entries(
        raw.objectLiteralParameters,
      );

      expect(parameters).toHaveLength(1);

      const [name, value]: [string, unknown] = parameters[0]!;

      return {
        sql: raw.getSql("column").replace(`:${name}`, ":value"),
        value: value,
      };
    };

    const [letGo, heldTooLong]: [JSONObject, JSONObject] =
      IncidentService.getCreatedNotificationsDueQueries(now) as unknown as [
        JSONObject,
        JSONObject,
      ];

    expect(Object.keys(letGo).sort()).toEqual([
      "createdAt",
      "isOwnerNotifiedOfResourceCreation",
    ]);
    expect(letGo["isOwnerNotifiedOfResourceCreation"]).toBe(false);
    expect(comparison(letGo["createdAt"])).toEqual({
      sql: "(column <= :value)",
      value: due.createdBefore,
    });

    expect(Object.keys(heldTooLong)).toEqual(["createdNotificationHeldAt"]);
    expect(comparison(heldTooLong["createdNotificationHeldAt"])).toEqual({
      sql: "(column <= :value)",
      value: due.heldBefore,
    });
  });
});

/*
 * The owners a declarer picks are asked about on the incident as it will be
 * saved - with the labels its template gives it - before it takes a number:
 * a pick they may not add refuses the declare. The template's own owners are
 * the template's to name, and are added once the incident is saved, as
 * before, whoever declares from it.
 */
describe("the owners a dashboard declare picks", () => {
  const PRODUCTION: ObjectID = new ObjectID(
    "b1000000-0000-4000-8000-0000000000a1",
  );
  const PICKED_USER_ID: ObjectID = new ObjectID(
    "f0000000-0000-4000-8000-0000000000b1",
  );

  // A project member holding `rows`.
  const declarer: (
    rows: Array<{ permission: Permission; labelIds?: Array<ObjectID> }>,
  ) => DatabaseCommonInteractionProps = (
    rows: Array<{ permission: Permission; labelIds?: Array<ObjectID> }>,
  ): DatabaseCommonInteractionProps => {
    return {
      tenantId: PROJECT_ID,
      userId: new ObjectID(DECLARING_USER_ID),
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: {
          _type: "UserTenantAccessPermission",
          projectId: PROJECT_ID,
          permissions: rows.map(
            (row: {
              permission: Permission;
              labelIds?: Array<ObjectID>;
            }): UserPermission => {
              return {
                _type: "UserPermission",
                permission: row.permission,
                labelIds: row.labelIds || [],
                isBlockPermission: false,
                scope:
                  row.labelIds && row.labelIds.length > 0
                    ? PermissionScope.Labels
                    : PermissionScope.All,
              };
            },
          ),
        } as UserTenantAccessPermission,
      },
    };
  };

  // May declare incidents, and add owners only to those carrying Production.
  const LABEL_LIMITED_OWNERS: Array<{
    permission: Permission;
    labelIds?: Array<ObjectID>;
  }> = [
    { permission: Permission.CreateProjectIncident },
    { permission: Permission.ReadProjectIncident },
    { permission: Permission.CreateIncidentOwnerUser, labelIds: [PRODUCTION] },
  ];

  // Declares from the template through the real create hook.
  const declare: (
    props: DatabaseCommonInteractionProps,
    miscDataProps: JSONObject,
  ) => Promise<OnCreate<Incident>> = (
    props: DatabaseCommonInteractionProps,
    miscDataProps: JSONObject,
  ): Promise<OnCreate<Incident>> => {
    const incident: Incident = new Incident();
    incident.projectId = PROJECT_ID;
    incident.title = "Checkout is down";
    incident.incidentSeverityId = new ObjectID(FORM_SEVERITY_ID);
    incident.createdIncidentTemplateId = TEMPLATE_ID;

    return (
      IncidentService as unknown as { onBeforeCreate: OnBeforeCreate }
    ).onBeforeCreate({
      data: incident,
      miscDataProps: miscDataProps,
      props: props,
    });
  };

  // The template declared from, carrying `labelIds`.
  const templateCarrying: (labelIds: Array<ObjectID>) => void = (
    labelIds: Array<ObjectID>,
  ): void => {
    const template: IncidentTemplate = new IncidentTemplate();
    template._id = TEMPLATE_ID;
    template.initialIncidentStateId = new ObjectID(TEMPLATE_STATE_ID);
    template.labels = labelIds.map((labelId: ObjectID): Label => {
      const label: Label = new Label();
      label._id = labelId.toString();
      return label;
    });

    jest
      .spyOn(IncidentTemplateService, "findOneBy")
      .mockResolvedValue(template as never);
  };

  beforeEach(() => {
    // The root cause names the declaring user.
    jest
      .spyOn(UserService, "getUserMarkdownString")
      .mockResolvedValue("Ada" as never);
  });

  test("a declarer who may add no owners still declares from a template that names some", async () => {
    const asked: ReturnType<typeof jest.spyOn> = jest.spyOn(
      OwnerRuleAssignment,
      "checkOwnersPickedOnCreate",
    );

    const incident: Incident = new Incident();
    incident.projectId = PROJECT_ID;
    incident.title = "Checkout is down";
    incident.incidentSeverityId = new ObjectID(FORM_SEVERITY_ID);

    const created: Incident = await IncidentService.createFromTemplate({
      templateId: new ObjectID(TEMPLATE_ID),
      data: incident,
      props: declarer([
        { permission: Permission.CreateProjectIncident },
        { permission: Permission.ReadProjectIncident },
      ]),
    });

    expect(created.id?.toString()).toBe(INCIDENT_ID);
    expect(ProjectService.incrementAndGetIncidentCounter).toHaveBeenCalledTimes(
      1,
    );

    // No pick of theirs is asked about: the template's owners are its own.
    expect(asked).toHaveBeenCalledTimes(1);
    expect(
      (asked.mock.calls[0]![0] as { miscDataProps: JSONObject }).miscDataProps,
    ).toEqual({});
  });

  test("a declarer who picks owners they may not add is refused before the incident takes a number", async () => {
    await expect(
      declare(
        declarer([
          { permission: Permission.CreateProjectIncident },
          { permission: Permission.ReadProjectIncident },
        ]),
        { ownerUsers: [PICKED_USER_ID] },
      ),
    ).rejects.toThrow(NotAuthorizedException);

    expect(
      ProjectService.incrementAndGetIncidentCounter,
    ).not.toHaveBeenCalled();
  });

  test("a pick is asked about with the labels the template gives the incident", async () => {
    templateCarrying([PRODUCTION]);

    const onCreate: OnCreate<Incident> = await declare(
      declarer(LABEL_LIMITED_OWNERS),
      { ownerUsers: [PICKED_USER_ID] },
    );

    expect(
      (onCreate.createBy.data.labels || []).map((label: Label): string => {
        return label.id!.toString();
      }),
    ).toEqual([PRODUCTION.toString()]);
    expect(ProjectService.incrementAndGetIncidentCounter).toHaveBeenCalledTimes(
      1,
    );
  });

  test("and refused when the incident will carry none of its permission's labels", async () => {
    templateCarrying([]);
    // findLabelNames is private: spied through a view of it, typed as it is.
    jest
      .spyOn(
        DatabaseService as unknown as {
          findLabelNames: (typeof DatabaseService)["findLabelNames"];
        },
        "findLabelNames",
      )
      .mockResolvedValue(["Production"]);

    const attempt: Promise<OnCreate<Incident>> = declare(
      declarer(LABEL_LIMITED_OWNERS),
      { ownerUsers: [PICKED_USER_ID] },
    );

    await expect(attempt).rejects.toThrow(CreateScopeException);
    await expect(attempt).rejects.toThrow("Production");
    expect(
      ProjectService.incrementAndGetIncidentCounter,
    ).not.toHaveBeenCalled();
  });
});
