import DatabaseConfig from "../../../../Server/DatabaseConfig";
import Queue from "../../../../Server/Infrastructure/Queue";
import AccessTokenService from "../../../../Server/Services/AccessTokenService";
import ProjectCallSMSConfigService from "../../../../Server/Services/ProjectCallSMSConfigService";
import ProjectService from "../../../../Server/Services/ProjectService";
import PushNotificationService from "../../../../Server/Services/PushNotificationService";
import SecurityCaseFeedService from "../../../../Server/Services/SecurityCaseFeedService";
import SecurityCaseService, {
  SECURITY_CASE_OPENED_BY_DETECTION_KEY,
} from "../../../../Server/Services/SecurityCaseService";
import SecurityPlaybookRunService from "../../../../Server/Services/SecurityPlaybookRunService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import TeamService from "../../../../Server/Services/TeamService";
import UserEmailService from "../../../../Server/Services/UserEmailService";
import UserNotificationSettingService from "../../../../Server/Services/UserNotificationSettingService";
import UserService from "../../../../Server/Services/UserService";
import WorkspaceNotificationLogService from "../../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../../Server/Services/WorkspaceProjectAuthTokenService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../../Server/Types/Database/UpdateBy";
import EmailRollupWriter from "../../../../Server/Utils/EmailRollup/EmailRollupWriter";
import SecurityCaseNotifications, {
  SECURITY_CASE_NOTIFICATION_JOB,
} from "../../../../Server/Utils/SecurityCase/SecurityCaseNotifications";
import SecurityPlaybookEngine from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookEngine";
import SecurityPlaybookTargets from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookTargets";
import WorkspaceUtil from "../../../../Server/Utils/Workspace/Workspace";
import { WorkspaceSendMessageResponse } from "../../../../Server/Utils/Workspace/WorkspaceBase";
import Project from "../../../../Models/DatabaseModels/Project";
import SecurityCase from "../../../../Models/DatabaseModels/SecurityCase";
import SecurityPlaybookRun from "../../../../Models/DatabaseModels/SecurityPlaybookRun";
import Team from "../../../../Models/DatabaseModels/Team";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import UserEmail from "../../../../Models/DatabaseModels/UserEmail";
import UserNotificationSetting from "../../../../Models/DatabaseModels/UserNotificationSetting";
import WorkspaceNotificationRule from "../../../../Models/DatabaseModels/WorkspaceNotificationRule";
import URL from "../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Email from "../../../../Types/Email";
import EmailTemplateType from "../../../../Types/Email/EmailTemplateType";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import NotificationSettingEventType from "../../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import PositiveNumber from "../../../../Types/PositiveNumber";
import SecurityCasePriorityLevel from "../../../../Types/SecurityCase/SecurityCasePriorityLevel";
import SecurityCaseStage from "../../../../Types/SecurityCase/SecurityCaseStage";
import SecurityDetectionSource from "../../../../Types/SecurityCase/SecurityDetectionSource";
import { SecurityEntityType } from "../../../../Types/SecurityCase/SecurityEntity";
import { SecurityPlaybookActionType } from "../../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import SecurityPlaybookRunStatus from "../../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import {
  SecurityPlaybookTargetReason,
  SecurityPlaybookTargetState,
  buildPendingStepResults,
} from "../../../../Types/SecurityPlaybook/SecurityPlaybookStepResult";
import { SecurityPlaybookStep } from "../../../../Types/SecurityPlaybook/SecurityPlaybookStep";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import {
  ConditionType,
  NotificationRuleConditionCheckOn,
} from "../../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import WorkspaceMessagePayload, {
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
  WorkspacePayloadMarkdown,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import SecurityDetection from "../../../../Models/DatabaseModels/SecurityDetection";
import SecurityEventConnection from "../../../../Models/DatabaseModels/SecurityEventConnection";
import WorkspaceProjectAuthToken from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import SecurityDetectionService from "../../../../Server/Services/SecurityDetectionService";
import SecurityEventConnectionService from "../../../../Server/Services/SecurityEventConnectionService";
import ThreatIntelIndicatorService from "../../../../Server/Services/ThreatIntelIndicatorService";
import UserMattermostService from "../../../../Server/Services/UserMattermostService";
import UserMicrosoftTeamsService from "../../../../Server/Services/UserMicrosoftTeamsService";
import UserSlackService from "../../../../Server/Services/UserSlackService";
import WorkspaceLiveMessageService from "../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceUserNotificationService, {
  SendWorkspaceDirectMessageOptions,
} from "../../../../Server/Services/WorkspaceUserNotificationService";
import UserMattermost from "../../../../Models/DatabaseModels/UserMattermost";
import UserMicrosoftTeams from "../../../../Models/DatabaseModels/UserMicrosoftTeams";
import UserSlack from "../../../../Models/DatabaseModels/UserSlack";
import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import { getJestSpyOn } from "../../../Spy";
import {
  TEST_PRIORITY_IDS,
  testPriorityId,
  testStatusId,
} from "../../../Helpers/SecurityCaseValues";
import { stubSecurityCaseValues } from "../../../Helpers/SecurityCaseValuesStub";
import { FindOperator } from "typeorm";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * SECURITY CASE NOTIFICATIONS, END TO END.
 *
 * From the change that starts it to what leaves OneUptime, through the real
 * code of every step between: the case service's hooks queue a job; the job
 * (what the Worker runs) picks the people; the user notification machinery
 * every other event uses reads each person's setting and sends their email
 * and push; the workspace rules match the case and post it to Slack. Only
 * the database rows, the queue and the last hop out (the email writer, the
 * push sender, the Slack API) are stand-ins.
 *
 * The project: a Project Owner who kept every default, a security analyst on
 * the Blue Team who chose Medium and above, and a developer who cannot see
 * security cases. One Slack rule posts High and Critical cases to #soc.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CASE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const RUN_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const BLUE_TEAM_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const OWNER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-000000000001");
const ANALYST_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-000000000002",
);
const DEVELOPER_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-000000000003",
);

interface Person {
  id: ObjectID;
  name: string;
  email: string;
  permissions: Array<Permission>;
  teamIds: Array<string>;
}

const PEOPLE: Array<Person> = [
  {
    id: OWNER_ID,
    name: "Olivia Owner",
    email: "olivia@example.com",
    permissions: [Permission.ProjectOwner],
    teamIds: [],
  },
  {
    id: ANALYST_ID,
    name: "Ana Analyst",
    email: "ana@example.com",
    permissions: [Permission.SecurityMember],
    teamIds: [BLUE_TEAM_ID.toString()],
  },
  {
    id: DEVELOPER_ID,
    name: "Dev Eloper",
    email: "dev@example.com",
    permissions: [Permission.ProjectMember],
    teamIds: [BLUE_TEAM_ID.toString()],
  },
];

function person(userId: unknown): Person | undefined {
  return PEOPLE.find((candidate: Person): boolean => {
    return candidate.id.toString() === String(userId);
  });
}

/*
 * The people a read names: one person, or everybody a notice tells, read
 * at once inside the pass that names them (QueryHelper.any; SharedReads,
 * #12603).
 */
function peopleNamedBy(userId: unknown): Array<Person> {
  const ids: Array<string> =
    userId instanceof FindOperator
      ? Object.values(
          (userId.objectLiteralParameters as
            | Record<string, unknown>
            | undefined) || {},
        ).flatMap((value: unknown): Array<string> => {
          return Array.isArray(value) ? value.map(String) : [];
        })
      : [String(userId)];

  return PEOPLE.filter((candidate: Person): boolean => {
    return ids.includes(candidate.id.toString());
  });
}

// Each person's notification settings rows, by event: what joining a project wrote.
let settingRows: Map<string, UserNotificationSetting>;
let securityCase: SecurityCase;
let run: SecurityPlaybookRun | null;
let jobs: Array<JSONObject>;
let emails: Array<{
  to: string;
  userId: string;
  eventType: string;
  subject: string;
  templateType: string;
  vars: JSONObject;
}>;
let pushes: Array<{ userId: string; title: string }>;
// The run each push names, for the app to open its approval.
let pushRuns: Array<string>;
let slackPosts: Array<WorkspaceMessagePayload>;
let feed: Array<string>;

function settingKey(userId: unknown, eventType: unknown): string {
  return `${String(userId)}|${String(eventType)}`;
}

function seedDefaults(): void {
  for (const member of PEOPLE) {
    for (const eventType of [
      NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
    ]) {
      const row: UserNotificationSetting = new UserNotificationSetting();
      row.userId = member.id;
      row.projectId = PROJECT_ID;
      row.eventType = eventType;
      row.alertByEmail = true;
      row.alertByPush = true;
      settingRows.set(settingKey(member.id, eventType), row);
    }
  }

  // The analyst hears about Medium cases too.
  settingRows.get(
    settingKey(
      ANALYST_ID,
      NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
    ),
  )!.minimumSecurityCasePriorityId = testPriorityId(
    SecurityCasePriorityLevel.Medium,
  );
}

function propsFor(member: Person): DatabaseCommonInteractionProps {
  return {
    userId: member.id,
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: [Permission.ProjectUser, ...member.permissions].map(
          (permission: Permission) => {
            return { _type: "UserPermission", permission, labelIds: [] };
          },
        ),
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

function slackRule(): WorkspaceNotificationRule {
  const rule: WorkspaceNotificationRule = new WorkspaceNotificationRule();
  rule.id = ObjectID.generate();
  rule.workspaceType = WorkspaceType.Slack;
  rule.eventType = NotificationRuleEventType.SecurityCase;
  rule.notificationRule = {
    _type: "SecurityCaseNotificationRule",
    filterCondition: FilterCondition.All,
    filters: [
      {
        checkOn: NotificationRuleConditionCheckOn.SecurityCasePriority,
        conditionType: ConditionType.ContainsAny,
        // The project's own priorities, by id.
        value: [
          TEST_PRIORITY_IDS[SecurityCasePriorityLevel.Critical],
          TEST_PRIORITY_IDS[SecurityCasePriorityLevel.High],
        ],
      },
    ],
    shouldPostToExistingChannel: true,
    existingChannelNames: "soc",
  } as never;
  return rule;
}

beforeEach(() => {
  // The project's priorities and statuses: a new project's.
  stubSecurityCaseValues();
  settingRows = new Map();
  run = null;
  jobs = [];
  emails = [];
  pushes = [];
  pushRuns = [];
  slackPosts = [];
  feed = [];
  seedDefaults();

  securityCase = new SecurityCase();
  securityCase._id = CASE_ID.toString();
  securityCase.projectId = PROJECT_ID;
  securityCase.caseNumberWithPrefix = "CASE-12";
  securityCase.title = "Credential dumping on web-01";
  securityCase.description =
    "Detection rule **Credential dumping tool** matched.";
  securityCase.securityCasePriorityId = testPriorityId(
    SecurityCasePriorityLevel.Medium,
  );
  securityCase.securityCaseStatusId = testStatusId(SecurityCaseStage.New);
  securityCase.source = SecurityDetectionSource.DetectionRule;
  securityCase.entities = [
    { type: SecurityEntityType.Host, value: "web-01" },
  ] as unknown as JSONArray;
  securityCase.mitreTactics = ["TA0006"];
  securityCase.detectionCount = 1;
  securityCase.groupingKey = "entity:web-01";
  securityCase.createdAt = new Date();
  securityCase.labels = [];

  // ---- The rows ----

  getJestSpyOn(SecurityCaseService, "findOneBy").mockImplementation(
    async () => {
      return securityCase;
    },
  );
  getJestSpyOn(SecurityCaseService, "findOneById").mockImplementation(
    async () => {
      return securityCase;
    },
  );
  getJestSpyOn(
    SecurityCaseService,
    "compareAndSetColumnsByIdWithoutHooks",
  ).mockImplementation(async (args: unknown) => {
    const { data, expectedData } = args as {
      data: JSONObject;
      expectedData: JSONObject;
    };

    const current: string = securityCase.notifiedSecurityCasePriorityId
      ? securityCase.notifiedSecurityCasePriorityId.toString()
      : "";
    const expected: string = expectedData["notifiedSecurityCasePriorityId"]
      ? String(expectedData["notifiedSecurityCasePriorityId"])
      : "";

    if (current !== expected) {
      return false;
    }

    securityCase.notifiedSecurityCasePriorityId = data[
      "notifiedSecurityCasePriorityId"
    ] as unknown as ObjectID;
    return true;
  });
  getJestSpyOn(
    SecurityCaseService,
    "updateColumnsByIdWithoutHooks",
  ).mockResolvedValue(undefined as never);

  getJestSpyOn(ProjectService, "findOneById").mockImplementation(async () => {
    const project: Project = new Project();
    project.name = "Acme";
    return project;
  });

  getJestSpyOn(TeamMemberService, "findBy").mockImplementation(
    async (args: unknown) => {
      const query: JSONObject = (args as { query: JSONObject }).query;
      const teamId: string | undefined = query["teamId"]
        ? String(query["teamId"])
        : undefined;

      return PEOPLE.filter((member: Person): boolean => {
        return !teamId || member.teamIds.includes(teamId);
      }).map((member: Person): TeamMember => {
        const row: TeamMember = new TeamMember();
        row.userId = member.id;
        const user: User = new User();
        user.name = member.name as never;
        user.email = new Email(member.email);
        row.user = user;
        return row;
      });
    },
  );

  getJestSpyOn(UserService, "findOneById").mockImplementation(
    async (args: unknown) => {
      const member: Person | undefined = person((args as { id: ObjectID }).id);
      if (!member) {
        return null;
      }
      const user: User = new User();
      user.name = member.name as never;
      user.email = new Email(member.email);
      return user;
    },
  );

  getJestSpyOn(TeamService, "findOneById").mockImplementation(async () => {
    const team: Team = new Team();
    team.name = "Blue Team";
    return team;
  });

  getJestSpyOn(
    AccessTokenService,
    "getDatabaseCommonInteractionPropsByUserAndProject",
  ).mockImplementation(async (args: unknown) => {
    return propsFor(person((args as { userId: ObjectID }).userId)!);
  });

  // The settings: read back for the people the case reaches, and per send.
  getJestSpyOn(UserNotificationSettingService, "findBy").mockImplementation(
    async (args: unknown) => {
      const eventType: string = String(
        (args as { query: JSONObject }).query["eventType"],
      );
      return Array.from(settingRows.values()).filter(
        (row: UserNotificationSetting): boolean => {
          return row.eventType === eventType;
        },
      );
    },
  );
  getJestSpyOn(UserNotificationSettingService, "findOneBy").mockImplementation(
    async (args: unknown) => {
      const query: JSONObject = (args as { query: JSONObject }).query;
      // The membership check wraps the user id; the rows are members' anyway.
      const userId: string = String(
        (query["userId"] as unknown as { value?: unknown })?.value ??
          query["userId"],
      );
      const match: UserNotificationSetting | undefined = Array.from(
        settingRows.values(),
      ).find((row: UserNotificationSetting): boolean => {
        return (
          row.eventType === query["eventType"] &&
          (userId.includes(row.userId!.toString()) ||
            JSON.stringify(query["userId"]).includes(row.userId!.toString()))
        );
      });
      return match || null;
    },
  );
  // Every member has their rows already; nothing is created.
  getJestSpyOn(UserNotificationSettingService, "countBy").mockResolvedValue(
    new PositiveNumber(1) as never,
  );

  // Each person's address, saying whose it is.
  getJestSpyOn(UserEmailService, "findBy").mockImplementation(
    async (args: unknown) => {
      return peopleNamedBy((args as { query: JSONObject }).query["userId"]).map(
        (member: Person): UserEmail => {
          const address: UserEmail = new UserEmail();
          address.userId = member.id;
          address.email = new Email(member.email);
          return address;
        },
      );
    },
  );

  getJestSpyOn(DatabaseConfig, "getDashboardUrl").mockResolvedValue(
    URL.fromString("https://oneuptime.example.com/dashboard") as never,
  );
  getJestSpyOn(
    ProjectCallSMSConfigService,
    "getProjectDefaultTwilioConfig",
  ).mockResolvedValue(undefined as never);

  // ---- The last hop out ----

  getJestSpyOn(EmailRollupWriter, "sendOrRollup").mockImplementation(
    async (args: unknown) => {
      const data: {
        toEmail: Email;
        userId: ObjectID;
        eventType: string;
        emailEnvelope: {
          subject: string;
          templateType: string;
          vars: JSONObject;
        };
      } = args as never;
      emails.push({
        to: data.toEmail.toString(),
        userId: data.userId.toString(),
        eventType: data.eventType,
        subject: data.emailEnvelope.subject,
        templateType: data.emailEnvelope.templateType,
        vars: data.emailEnvelope.vars,
      });
    },
  );

  getJestSpyOn(
    PushNotificationService,
    "sendPushNotificationToUser",
  ).mockImplementation(
    async (userId: unknown, _projectId: unknown, message: unknown) => {
      pushes.push({
        userId: String(userId),
        title: (message as { title: string }).title,
      });

      const runId: unknown = (
        message as { data?: { runId?: unknown } | undefined }
      ).data?.runId;

      if (runId) {
        pushRuns.push(String(runId));
      }
    },
  );

  getJestSpyOn(WorkspaceNotificationRuleService, "findBy").mockImplementation(
    async (args: unknown) => {
      const query: JSONObject = (args as { query: JSONObject }).query;
      return query["workspaceType"] === WorkspaceType.Slack &&
        query["eventType"] === NotificationRuleEventType.SecurityCase
        ? [slackRule()]
        : [];
    },
  );
  getJestSpyOn(
    WorkspaceProjectAuthTokenService,
    "getProjectAuths",
  ).mockResolvedValue([] as never);
  /*
   * Slack is connected (the post below is where it would go); no rule opens
   * a channel, so the connections themselves are never read.
   */
  getJestSpyOn(
    WorkspaceNotificationRuleService,
    "hasConnectedWorkspace",
  ).mockResolvedValue(true as never);
  getJestSpyOn(
    WorkspaceUtil,
    "postMessageToAllWorkspaceChannelsAsBot",
  ).mockImplementation(async (args: unknown) => {
    slackPosts.push(
      ...(
        args as { messagePayloadsByWorkspace: Array<WorkspaceMessagePayload> }
      ).messagePayloadsByWorkspace,
    );
    return [] as Array<WorkspaceSendMessageResponse>;
  });
  getJestSpyOn(WorkspaceNotificationLogService, "create").mockResolvedValue(
    undefined as never,
  );

  getJestSpyOn(
    SecurityCaseFeedService,
    "createSecurityCaseFeedItem",
  ).mockImplementation(async (args: unknown) => {
    feed.push(String((args as JSONObject)["feedInfoInMarkdown"]));
  });

  getJestSpyOn(SecurityPlaybookRunService, "findOneBy").mockImplementation(
    async () => {
      return run;
    },
  );

  // ---- The queue: what the Worker would be handed ----

  getJestSpyOn(Queue, "addJob").mockImplementation(
    async (
      _queue: unknown,
      _jobId: unknown,
      jobName: unknown,
      data: unknown,
    ) => {
      if (jobName === SECURITY_CASE_NOTIFICATION_JOB) {
        jobs.push(data as JSONObject);
      }
    },
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

// What the Worker does with every queued notification job.
async function runQueuedJobs(): Promise<void> {
  while (jobs.length > 0) {
    await SecurityCaseNotifications.runJob(jobs.shift()!);
  }
}

type CaseHooks = {
  onCreateSuccess: (
    onCreate: OnCreate<SecurityCase>,
    createdItem: SecurityCase,
  ) => Promise<SecurityCase>;
  onUpdateSuccess: (
    onUpdate: OnUpdate<SecurityCase>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<SecurityCase>>;
};

const caseHooks: CaseHooks = SecurityCaseService as unknown as CaseHooks;

async function openCaseFromDetection(): Promise<void> {
  await caseHooks.onCreateSuccess(
    {
      createBy: {
        data: new SecurityCase(),
        props: { isRoot: true },
        miscDataProps: { [SECURITY_CASE_OPENED_BY_DETECTION_KEY]: true },
      } as unknown as CreateBy<SecurityCase>,
      carryForward: undefined,
    },
    securityCase,
  );
}

async function changeCase(data: {
  change: JSONObject;
  userId?: ObjectID | undefined;
}): Promise<void> {
  const before: SecurityCase = securityCase;

  await caseHooks.onUpdateSuccess(
    {
      updateBy: {
        query: { _id: CASE_ID },
        data: data.change,
        props: data.userId
          ? { userId: data.userId, tenantId: PROJECT_ID }
          : { isRoot: true },
      } as unknown as UpdateBy<SecurityCase>,
      carryForward: new Map([
        [
          CASE_ID.toString(),
          {
            id: CASE_ID.toString(),
            projectId: PROJECT_ID,
            statusId: before.securityCaseStatusId?.toString(),
            priorityId: before.securityCasePriorityId?.toString(),
            verdict: undefined,
            assignedToUserId: before.assignedToUserId?.toString(),
            assignedToTeamId: before.assignedToTeamId?.toString(),
            acknowledgedAt: undefined,
            containedAt: undefined,
          },
        ],
      ]),
    },
    [CASE_ID],
  );

  // The write itself, as the database would have made it.
  Object.assign(securityCase, data.change);
}

function slackMarkdown(): Array<string> {
  return slackPosts.map((payload: WorkspaceMessagePayload): string => {
    return (payload.messageBlocks[0] as WorkspacePayloadMarkdown).text;
  });
}

/*
 * A Critical case on the Blue Team, and a run whose containment step will
 * wait for approval when the engine reaches it: what the approval tests run.
 */
function setUpRunWaitingForApproval(): void {
  securityCase.securityCasePriorityId = testPriorityId(
    SecurityCasePriorityLevel.Critical,
  );
  securityCase.notifiedSecurityCasePriorityId = testPriorityId(
    SecurityCasePriorityLevel.Critical,
  );
  securityCase.assignedToTeamId = BLUE_TEAM_ID;

  const steps: Array<SecurityPlaybookStep> = [
    {
      id: "contain",
      action: SecurityPlaybookActionType.ContainCrowdStrikeHost,
      config: { connectionId: "66666666-6666-4666-8666-666666666666" },
      requiresApproval: true,
      continueOnFailure: false,
      onlyIfThreatIntelMatched: false,
    },
  ];

  run = new SecurityPlaybookRun();
  run._id = RUN_ID.toString();
  run.projectId = PROJECT_ID;
  run.securityCaseId = CASE_ID;
  run.playbookName = "Contain compromised host";
  run.status = SecurityPlaybookRunStatus.Queued;
  run.steps = steps as unknown as JSONArray;
  run.stepResults = buildPendingStepResults(steps) as unknown as JSONArray;
  run.currentStepIndex = 0;

  // The engine, as the Worker runs it: it stops at the step and asks.
  getJestSpyOn(SecurityPlaybookRunService, "findOneById").mockImplementation(
    async () => {
      return run;
    },
  );
  getJestSpyOn(
    SecurityPlaybookRunService,
    "compareAndSetColumnsByIdWithoutHooks",
  ).mockImplementation(async (args: unknown) => {
    const { data, expectedData } = args as {
      data: JSONObject;
      expectedData: JSONObject;
    };
    if (run!.status !== expectedData["status"]) {
      return false;
    }
    run!.status = data["status"] as SecurityPlaybookRunStatus;
    return true;
  });
  // What the engine saves is what the job reads back, as from the database.
  getJestSpyOn(SecurityPlaybookRunService, "updateOneById").mockImplementation(
    async (args: unknown) => {
      Object.assign(run!, (args as { data: JSONObject }).data);
    },
  );
  getJestSpyOn(
    SecurityPlaybookRunService,
    "updateColumnsByIdWithoutHooks",
  ).mockResolvedValue(undefined as never);

  // The step proposes the host the case is about (SecurityPlaybookTargets).
  getJestSpyOn(SecurityPlaybookTargets, "selectTargets").mockResolvedValue([
    {
      type: SecurityEntityType.Host,
      value: "web-01",
      reason: SecurityPlaybookTargetReason.GroupedOn,
      state: SecurityPlaybookTargetState.Proposed,
    },
  ] as never);

  /*
   * The approval says what the step acts through and what the case holds
   * (#10341): the CrowdStrike connection by its name, the requests behind
   * the case as its detection kept them, and nothing threat intel knows.
   */
  getJestSpyOn(SecurityEventConnectionService, "findOneBy").mockImplementation(
    async () => {
      const connection: SecurityEventConnection = new SecurityEventConnection();
      connection.name = "CrowdStrike (prod)";
      return connection;
    },
  );
  getJestSpyOn(SecurityDetectionService, "findBy").mockImplementation(
    async () => {
      const detection: SecurityDetection = new SecurityDetection();
      detection.matchedEvents = {
        events: [],
        outcomes: { "Reached App": 3, Rejected: 9 },
      };
      return [detection];
    },
  );
  getJestSpyOn(
    ThreatIntelIndicatorService,
    "findActiveIndicatorsByValues",
  ).mockResolvedValue([] as never);
  // Slack is connected: the approval is posted, with its buttons, and kept.
  getJestSpyOn(
    WorkspaceProjectAuthTokenService,
    "getProjectAuths",
  ).mockImplementation(async () => {
    const projectAuth: WorkspaceProjectAuthToken =
      new WorkspaceProjectAuthToken();
    projectAuth.projectId = PROJECT_ID;
    projectAuth.workspaceType = WorkspaceType.Slack;
    projectAuth.authToken = "xoxb-project-token";
    return [projectAuth];
  });
}

describe("a security case from opening to approval", () => {
  test("a Medium case reaches the analyst who chose Medium, and stays out of #soc", async () => {
    await openCaseFromDetection();
    await runQueuedJobs();

    expect(
      emails.map((email: { to: string }) => {
        return email.to;
      }),
    ).toEqual(["ana@example.com"]);
    expect(emails[0]!.templateType).toBe(EmailTemplateType.SecurityCaseOpened);
    expect(emails[0]!.subject).toBe(
      "[CASE-12] New Medium security case: Credential dumping on web-01",
    );
    expect(emails[0]!.vars["caseViewLink"]).toBe(
      `https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/security-events/cases/${CASE_ID.toString()}`,
    );
    expect(pushes).toEqual([
      {
        userId: ANALYST_ID.toString(),
        title: "New Medium security case CASE-12",
      },
    ]);
    // The #soc rule is for High and Critical cases.
    expect(slackPosts).toEqual([]);
    expect(feed).toEqual(["🔔 Notified 1 person of this new **Medium** case."]);
  });

  test("rising to Critical reaches the owner, not the analyst again, and #soc hears of it", async () => {
    await openCaseFromDetection();
    await runQueuedJobs();
    emails = [];
    pushes = [];
    feed = [];

    // A more severe detection joined: the ingest raises the case as root.
    await changeCase({
      change: {
        securityCasePriorityId: testPriorityId(
          SecurityCasePriorityLevel.Critical,
        ),
      },
    });
    await runQueuedJobs();

    expect(
      emails.map((email: { to: string }) => {
        return email.to;
      }),
    ).toEqual(["olivia@example.com"]);
    // People were told about it at Medium, so this is a rise, not a new case.
    expect(emails[0]!.subject).toBe(
      "[CASE-12] Security case is now Critical: Credential dumping on web-01",
    );
    expect(slackPosts).toHaveLength(1);
    expect(slackPosts[0]!.channelNames).toEqual(["soc"]);
    expect(slackMarkdown()[0]).toContain(
      "🚩 **Security case is now Critical**",
    );
    expect(slackMarkdown()[0]).toContain("Priority **Critical**");
    // The developer, who cannot see security cases, never heard a thing.
    expect(
      [...emails, ...pushes].some((item: { userId: string }) => {
        return item.userId === DEVELOPER_ID.toString();
      }),
    ).toBe(false);
  });

  test("moved to the Blue Team by the owner: its members who can see it are told, the owner is not", async () => {
    securityCase.securityCasePriorityId = testPriorityId(
      SecurityCasePriorityLevel.High,
    );
    securityCase.notifiedSecurityCasePriorityId = testPriorityId(
      SecurityCasePriorityLevel.High,
    );

    await changeCase({
      change: { assignedToTeamId: BLUE_TEAM_ID },
      userId: OWNER_ID,
    });
    await runQueuedJobs();

    expect(emails).toEqual([
      expect.objectContaining({
        to: "ana@example.com",
        eventType:
          NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
        templateType: EmailTemplateType.SecurityCaseAssigned,
        subject:
          "[CASE-12] Security case assigned to Blue Team: Credential dumping on web-01",
      }),
    ]);
    expect(emails[0]!.vars["leadSentence"]).toBe(
      "Olivia Owner assigned this High security case to Blue Team, a team you are on.",
    );
    expect(slackMarkdown()[0]).toContain(
      "👤 **Security case assigned to Blue Team**",
    );
  });

  test("a containment step waiting for approval asks the analyst on the case", async () => {
    setUpRunWaitingForApproval();

    await SecurityPlaybookEngine.executeRun(RUN_ID);
    expect(run!.status).toBe(SecurityPlaybookRunStatus.WaitingForApproval);

    await runQueuedJobs();

    expect(emails).toEqual([
      expect.objectContaining({
        to: "ana@example.com",
        eventType:
          NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
        templateType: EmailTemplateType.SecurityPlaybookApprovalRequested,
        subject:
          "[CASE-12] Approval needed: Contain compromised host, step 1 (Contain the host in CrowdStrike)",
      }),
    ]);
    // The approver is told what the step would act on, why, and the rest of the evidence.
    expect(emails[0]!.vars["stepTargets"]).toBe(
      "web-01: the case is grouped on it",
    );
    expect(emails[0]!.vars["approvalAction"]).toBe(
      "Contain the host in CrowdStrike, through CrowdStrike (prod)",
    );
    expect(emails[0]!.vars["approvalEvidence"]).toBe(
      "12 requests behind the case: Turned away: 9, Reached the app: 3 Nothing it acts on is on your protected list.",
    );
    expect(emails[0]!.vars["approvalUndo"]).toBe(
      "Can be undone: each one, with Lift containment in CrowdStrike on the case.",
    );
    // Its button opens the approval on the case, never approves it.
    expect(emails[0]!.vars["caseViewLink"]).toBe(
      `https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/security-events/cases/${CASE_ID.toString()}/playbook-runs`,
    );
    expect(pushes).toEqual([
      {
        userId: ANALYST_ID.toString(),
        title: "Approval needed: Contain compromised host",
      },
    ]);
    // The push opens the approval itself, on the case.
    expect(pushRuns).toEqual([RUN_ID.toString()]);
    // #soc gets the approval with its buttons.
    expect(slackMarkdown()[0]).toContain("⏸️ **Approval needed on [CASE-12](");
    expect(
      slackPosts[0]!.messageBlocks
        .filter((block: WorkspaceMessageBlock): boolean => {
          return block._type === "WorkspacePayloadButtons";
        })
        .flatMap((block: WorkspaceMessageBlock): Array<string> => {
          return (block as WorkspacePayloadButtons).buttons.map(
            (button: WorkspaceMessagePayloadButton): string => {
              return button.title;
            },
          );
        }),
    ).toEqual(["Approve", "Reject", "Open Case"]);
  });

  test("an approver who chose chat gets the approval in Slack and Microsoft Teams, in their language, each copy kept as it lands; Mattermost gets the notice", async () => {
    setUpRunWaitingForApproval();

    // Ana chose Slack, Microsoft Teams and Mattermost for approvals, and reads German.
    const anaSetting: UserNotificationSetting = settingRows.get(
      settingKey(
        ANALYST_ID,
        NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
      ),
    )!;
    anaSetting.alertBySlack = true;
    anaSetting.alertByMicrosoftTeams = true;
    anaSetting.alertByMattermost = true;

    getJestSpyOn(UserService, "findOneById").mockImplementation(
      async (args: unknown) => {
        const member: Person | undefined = person(
          (args as { id: ObjectID }).id,
        );
        if (!member) {
          return null;
        }
        const user: User = new User();
        user.name = member.name as never;
        user.email = new Email(member.email);
        user.language = member.id.equals(ANALYST_ID) ? "de" : "en";
        return user;
      },
    );
    getJestSpyOn(UserSlackService, "findBy").mockResolvedValue([
      { slackUserId: "U0ANA" } as unknown as UserSlack,
    ] as never);
    getJestSpyOn(UserMicrosoftTeamsService, "findBy").mockResolvedValue([
      { microsoftTeamsUserId: "entra-ana" } as unknown as UserMicrosoftTeams,
    ] as never);
    getJestSpyOn(UserMattermostService, "findBy").mockResolvedValue([
      { mattermostUserId: "m".repeat(26) } as unknown as UserMattermost,
    ] as never);

    const directMessages: Array<SendWorkspaceDirectMessageOptions> = [];
    getJestSpyOn(
      WorkspaceUserNotificationService,
      "sendDirectMessageToUser",
    ).mockImplementation(async (options: unknown) => {
      directMessages.push(options as SendWorkspaceDirectMessageOptions);
    });
    const keptCopies: Array<WorkspaceLiveMessage> = [];
    getJestSpyOn(WorkspaceLiveMessageService, "create").mockImplementation(
      async (args: unknown) => {
        keptCopies.push((args as { data: WorkspaceLiveMessage }).data);
        return (args as { data: WorkspaceLiveMessage }).data;
      },
    );
    getJestSpyOn(
      WorkspaceLiveMessageService,
      "findByMessageKey",
    ).mockResolvedValue([] as never);

    await SecurityPlaybookEngine.executeRun(RUN_ID);
    await runQueuedJobs();

    expect(
      directMessages.map((message: SendWorkspaceDirectMessageOptions) => {
        return [message.workspaceType, message.workspaceUserId];
      }),
    ).toEqual([
      [WorkspaceType.Slack, "U0ANA"],
      [WorkspaceType.MicrosoftTeams, "entra-ana"],
      [WorkspaceType.Mattermost, "m".repeat(26)],
    ]);

    const [slack, teams, mattermost] = directMessages as [
      SendWorkspaceDirectMessageOptions,
      SendWorkspaceDirectMessageOptions,
      SendWorkspaceDirectMessageOptions,
    ];
    const buttonTitles: (
      message: SendWorkspaceDirectMessageOptions,
    ) => Array<string> = (
      message: SendWorkspaceDirectMessageOptions,
    ): Array<string> => {
      return message.messageBlocks
        .filter((block: WorkspaceMessageBlock): boolean => {
          return block._type === "WorkspacePayloadButtons";
        })
        .flatMap((block: WorkspaceMessageBlock): Array<string> => {
          return (block as WorkspacePayloadButtons).buttons.map(
            (button: WorkspaceMessagePayloadButton): string => {
              return button.title;
            },
          );
        });
    };

    // In German, with its buttons, and a notification line of its own.
    expect((slack.messageBlocks[0] as WorkspacePayloadMarkdown).text).toContain(
      "**Genehmigung nötig für [CASE-12](",
    );
    expect(buttonTitles(slack)).toEqual([
      "Genehmigen",
      "Ablehnen",
      "Fall öffnen",
    ]);
    expect(slack.notificationText).toBe(
      "Genehmigung nötig für CASE-12: Credential dumping on web-01",
    );
    // Microsoft Teams draws it as its cards do, with the same buttons.
    expect(teams.messageBlocks).not.toEqual(slack.messageBlocks);
    expect(buttonTitles(teams)).toEqual([
      "Genehmigen",
      "Ablehnen",
      "Fall öffnen",
    ]);
    // Each Slack and Teams copy is kept as it lands; Mattermost has no buttons for it.
    expect(typeof slack.onSent).toBe("function");
    expect(typeof teams.onSent).toBe("function");
    expect(mattermost.onSent).toBeUndefined();
    expect(buttonTitles(mattermost)).toEqual([]);
    expect(mattermost.messageBlocks).toHaveLength(1);
    expect(
      (mattermost.messageBlocks[0] as WorkspacePayloadMarkdown).text,
    ).toContain("Approval needed");

    await slack.onSent!({
      workspaceType: WorkspaceType.Slack,
      workspaceProjectId: "T0ACME",
      channelId: "D0ANA",
      messageId: "1760000000.000400",
    });

    expect(keptCopies).toHaveLength(1);
    expect(keptCopies[0]!.messageKey).toBe(
      `SecurityPlaybookApproval:${RUN_ID.toString()}:0`,
    );
    expect(keptCopies[0]!.channelId).toBe("D0ANA");
    expect(keptCopies[0]!.messageData).toEqual({
      language: "de",
      directMessageUserId: ANALYST_ID.toString(),
      workspaceProjectId: "T0ACME",
    });
  });
});
