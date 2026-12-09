import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Incident from "../../../../Models/DatabaseModels/Incident";
import AIRunService from "../../../../Server/Services/AIRunService";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import AlertService from "../../../../Server/Services/AlertService";
import AutoRemediationSuggestionService from "../../../../Server/Services/AutoRemediationSuggestionService";
import IncidentFeedService from "../../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../../Server/Services/IncidentService";
import DatabaseRequestType from "../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import PrivateRecordWriteCheck from "../../../../Server/Utils/Permission/PrivateRecordWriteCheck";
import { OPEN_FIX_PULL_REQUEST_ACTION } from "../../../../Server/Utils/AutoRemediation/RemediationApproval";
import CodeTaskAccess from "../../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskContextBuilder from "../../../../Server/Utils/AI/CodeTask/CodeTaskContextBuilder";
import CodeTaskGate from "../../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskListRows, {
  CodeTaskRepliesRead,
} from "../../../../Server/Utils/AI/CodeTask/CodeTaskListRows";
import CodeTaskRuns from "../../../../Server/Utils/AI/CodeTask/CodeTaskRuns";
import CodeTaskThread from "../../../../Server/Utils/AI/CodeTask/CodeTaskThread";
import DeclaredCodeOwner, {
  DeclaredCodeOwnerCandidate,
} from "../../../../Server/Utils/AI/Remediation/DeclaredCodeOwner";
import CloudAiTargets from "../../../../Server/Utils/AI/ResourceAccess/CloudAiTargets";
import ProductBrandingText from "../../../../Server/Utils/ProductBrandingText";
import DeclaredCodeChanges, {
  DECLARED_CODE_NOT_DECLARED_MESSAGE,
  DECLARED_CODE_NOT_LASTING_MESSAGE,
  DECLARED_CODE_ROLLED_BACK_MESSAGE,
  DECLARED_CODE_STEP_NOT_FOUND_MESSAGE,
} from "../../../../Server/Utils/AutoRemediation/DeclaredCodeChanges";
import URL from "../../../../Types/API/URL";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import { CodeTaskContextType } from "../../../../Types/AI/CodeTask";
import {
  AiRemediationCommand,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationCommandPolicyVerdict,
  AiRemediationRollbackStatus,
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import { GitOpsController } from "../../../../Types/AutoRemediation/AiRemediationGitOps";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { isErrorSentence } from "../../../../Types/Exception/ErrorMessageRule";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import AiResourceType from "../../../../Types/ResourceAiAgent/AiResourceType";
import { ResourceCommandTier } from "../../../../Types/ResourceAiAgent/ResourceAiAccess";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import {
  DeclaredCodeChangeState,
  DeclaredCodeKind,
  DeclaredCodeOwnerCandidateJSON,
  DeclaredCodeOwnerJSON,
  DeclaredCodeOwnerReason,
} from "../../../../Utils/AiRemediation/DeclaredCodeChange";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Server/Utils/AutoRemediation/DeclaredCodeChanges - a fix that lasts: a
 * step of OneUptime AI's fix that changes a cloud resource declared as code
 * becomes a pull request to that code, when a person asks.
 *
 *   - getOwner: the repositories that may hold the code, only those the
 *     reader may read, each with whether they may ask in it;
 *   - start: a Code task asked as Code asks one (permission, gate), the
 *     request written from the change, the incident as context, the task
 *     linked to the fix and its step; the same step asked again gets the
 *     task already on its way; the incident's feed - and its chat channels -
 *     say who asked;
 *   - list: each step's task as it stands - its newest turn, however many
 *     it has (issue #7131) - the pull request named only to a reader of
 *     its repository;
 *   - onPullRequestOpened: the pull request on the incident's feed and
 *     channels, for a task asked from a fix, from any of its turns.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);
const USER_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const SUGGESTION_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ALERT_ID: ObjectID = new ObjectID("aaaaaaaa-4444-4444-8444-444444444444");
const CLOUD_ACCOUNT_ID: string = "55555555-5555-4555-8555-555555555555";
const REPOSITORY_ID: string = "66666666-6666-4666-8666-666666666666";
const OTHER_REPOSITORY_ID: string = "77777777-7777-4777-8777-777777777777";
const TASK_ID: ObjectID = new ObjectID("88888888-8888-4888-8888-888888888888");
const ECS: string = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";

const PROPS: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: USER_ID,
} as DatabaseCommonInteractionProps;

function step(
  overrides: Partial<AiRemediationCommand> = {},
): AiRemediationCommand {
  return {
    sequence: 1,
    stepType: RunbookStepType.ResourceCommand,
    runnerId: ObjectID.generate().toString(),
    runnerNameSnapshot: "Cloud AI agent",
    resourceType: AiResourceType.AwsAccount,
    resourceId: CLOUD_ACCOUNT_ID,
    resourceNameSnapshot: "prod",
    resourceCommandTier: ResourceCommandTier.SafeWrite,
    managedAsCode: "Terraform",
    command: `cloud scale-out ${ECS} --count 4`,
    timeoutInMs: 60000,
    rationale: "Too few tasks for the load.",
    expectedEffect: "Latency falls.",
    policyVerdict: AiRemediationCommandPolicyVerdict.RequiresApproval,
    ...overrides,
  } as AiRemediationCommand;
}

function suggestion(
  commands: Array<AiRemediationCommand>,
  // Where the fix's rollback stands: none started, unless a test says.
  rollback: Pick<
    AiRemediationCommandPlan,
    "rollbackStatus" | "rollbackHeartbeatAt"
  > = {},
): AutoRemediationSuggestion {
  const row: AutoRemediationSuggestion = new AutoRemediationSuggestion();
  row.id = SUGGESTION_ID;
  row.projectId = PROJECT_ID;
  row.incidentId = INCIDENT_ID;
  row.commandPlan = { commands, ...rollback } as unknown as JSONObject;
  return row;
}

function codeRepository(id: string, name: string): CodeRepository {
  const row: CodeRepository = new CodeRepository();
  row.id = new ObjectID(id);
  row.name = name;
  row.organizationName = "acme";
  row.repositoryName = name;
  return row;
}

function candidate(
  id: string,
  name: string,
  reason: DeclaredCodeOwnerReason,
  score: number,
): DeclaredCodeOwnerCandidate {
  return {
    repository: {
      id,
      name,
      organizationName: "acme",
      repositoryName: name,
      mainBranchName: "main",
      gitHubAppInstallationId: "1",
    },
    reason,
    matchedPaths:
      reason === DeclaredCodeOwnerReason.HasNamedFile ? ["web/main.tf"] : [],
    score,
  };
}

function task(data: {
  id?: ObjectID;
  status: AIRunStatus;
  sequence?: number;
  needsUserInput?: boolean;
  repositoryId?: string;
}): AIRun {
  const run: AIRun = new AIRun();
  run.id = data.id || TASK_ID;
  run.status = data.status;
  run.needsUserInput = data.needsUserInput || false;
  run.codeRepositoryId = new ObjectID(data.repositoryId || REPOSITORY_ID);
  run.taskContext = {
    declaredCodeChange: {
      suggestionId: SUGGESTION_ID.toString(),
      sequence: data.sequence || 1,
      resourceType: AiResourceType.AwsAccount,
      resourceId: CLOUD_ACCOUNT_ID,
      command: `cloud scale-out ${ECS} --count 4`,
      managedAsCode: "Terraform",
    },
  } as never;
  return run;
}

describe("DeclaredCodeChanges", () => {
  let userRead: SpyInstance<
    typeof AutoRemediationSuggestionService.findOneById
  >;
  let rootRead: SpyInstance<typeof AutoRemediationSuggestionService.findOneBy>;
  let targetRead: SpyInstance<typeof CloudAiTargets.findChangeTarget>;
  let candidates: SpyInstance<typeof DeclaredCodeOwner.findCandidates>;
  let readable: SpyInstance<
    typeof CodeTaskAccess.listReadableRepositoriesByIds
  >;
  let canAsk: SpyInstance<typeof CodeTaskAccess.canAskInRepository>;
  let askable: SpyInstance<typeof CodeTaskAccess.listAskableRepositoryIds>;
  let getRepository: SpyInstance<typeof CodeTaskAccess.getReadableRepository>;
  let gate: SpyInstance<typeof CodeTaskGate.assertCanStart>;
  let contextBuild: SpyInstance<typeof CodeTaskContextBuilder.build>;
  let startTask: SpyInstance<typeof CodeTaskRuns.start>;
  let findRuns: SpyInstance<typeof AIRunService.findBy>;
  let findRun: SpyInstance<typeof AIRunService.findOneBy>;
  let replies: SpyInstance<typeof CodeTaskListRows.readReplies>;
  let pullRequests: SpyInstance<typeof CodeTaskListRows.readPullRequests>;
  let incidentFeed: SpyInstance<
    typeof IncidentFeedService.createIncidentFeedItem
  >;
  let alertFeed: SpyInstance<typeof AlertFeedService.createAlertFeedItem>;

  beforeEach(() => {
    userRead = jest
      .spyOn(AutoRemediationSuggestionService, "findOneById")
      .mockResolvedValue(suggestion([step()]));
    rootRead = jest
      .spyOn(AutoRemediationSuggestionService, "findOneBy")
      .mockResolvedValue(suggestion([step()]));
    targetRead = jest
      .spyOn(CloudAiTargets, "findChangeTarget")
      .mockResolvedValue({
        cloudResourceId: ObjectID.generate(),
        name: "web",
        providerResourceId: ECS,
        cloudTags: { team: "payments", "managed-by": "terraform" },
        managedAsCode: "Terraform",
      });
    candidates = jest
      .spyOn(DeclaredCodeOwner, "findCandidates")
      .mockResolvedValue([
        candidate(
          REPOSITORY_ID,
          "platform",
          DeclaredCodeOwnerReason.HasNamedFile,
          65,
        ),
        candidate(
          OTHER_REPOSITORY_ID,
          "checkout-app",
          DeclaredCodeOwnerReason.NoEvidence,
          0,
        ),
        candidate(
          ObjectID.generate().toString(),
          "secret-infra",
          DeclaredCodeOwnerReason.HasCodeOfKind,
          40,
        ),
      ]);
    /*
     * The repositories the reader may read, read by the ids asked for
     * (#10764): never a first page of the project's.
     */
    readable = jest
      .spyOn(CodeTaskAccess, "listReadableRepositoriesByIds")
      .mockImplementation(
        async (data: {
          repositoryIds: Array<ObjectID | string>;
        }): Promise<Array<CodeRepository>> => {
          const asked: Set<string> = new Set<string>(
            data.repositoryIds.map((id: ObjectID | string): string => {
              return id.toString().toLowerCase();
            }),
          );

          return [
            codeRepository(REPOSITORY_ID, "platform"),
            codeRepository(OTHER_REPOSITORY_ID, "checkout-app"),
          ].filter((repository: CodeRepository): boolean => {
            return asked.has(repository.id!.toString().toLowerCase());
          });
        },
      );
    canAsk = jest
      .spyOn(CodeTaskAccess, "canAskInRepository")
      .mockImplementation(
        async (data: { repositoryId: ObjectID }): Promise<boolean> => {
          return data.repositoryId.toString() === REPOSITORY_ID;
        },
      );
    // The same rule, for many repositories at once (#11076).
    askable = jest
      .spyOn(CodeTaskAccess, "listAskableRepositoryIds")
      .mockImplementation(
        async (data: {
          repositoryIds: Array<ObjectID | string>;
        }): Promise<Set<string>> => {
          return new Set<string>(
            data.repositoryIds
              .map((id: ObjectID | string): string => {
                return id.toString().toLowerCase();
              })
              .filter((id: string): boolean => {
                return id === REPOSITORY_ID.toLowerCase();
              }),
          );
        },
      );
    getRepository = jest
      .spyOn(CodeTaskAccess, "getReadableRepository")
      .mockResolvedValue(codeRepository(REPOSITORY_ID, "platform"));
    gate = jest
      .spyOn(CodeTaskGate, "assertCanStart")
      .mockResolvedValue(undefined);
    contextBuild = jest
      .spyOn(CodeTaskContextBuilder, "build")
      .mockResolvedValue([
        {
          type: CodeTaskContextType.Incident,
          label: "Incident #12",
          recordId: INCIDENT_ID.toString(),
        },
      ]);
    startTask = jest
      .spyOn(CodeTaskRuns, "start")
      .mockImplementation(async () => {
        const run: AIRun = new AIRun();
        run.id = TASK_ID;
        return run;
      });
    findRuns = jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    findRun = jest.spyOn(AIRunService, "findOneBy").mockResolvedValue(null);
    replies = jest
      .spyOn(CodeTaskListRows, "readReplies")
      .mockResolvedValue(new Map());
    pullRequests = jest
      .spyOn(CodeTaskListRows, "readPullRequests")
      .mockResolvedValue(new Map());
    incidentFeed = jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue({} as never);
    alertFeed = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue({} as never);
    /*
     * The fix's incident or alert, as it is now: public unless a test makes
     * it private - and the person reaches it, unless a test says not.
     */
    recordIsPrivate = false;
    incidentRead = jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation(async () => {
        const incident: Incident = new Incident(INCIDENT_ID);
        incident.isPrivate = recordIsPrivate;
        return incident;
      });
    alertRead = jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation(async () => {
        const alert: Alert = new Alert(ALERT_ID);
        alert.isPrivate = recordIsPrivate;
        return alert;
      });
    reaches = jest
      .spyOn(PrivateRecordWriteCheck, "reaches")
      .mockResolvedValue(true);
  });

  let recordIsPrivate: boolean;
  let incidentRead: SpyInstance<typeof IncidentService.findOneById>;
  let alertRead: SpyInstance<typeof AlertService.findOneById>;
  let reaches: SpyInstance<typeof PrivateRecordWriteCheck.reaches>;

  // A fix of the alert, rather than of the incident.
  function alertsSuggestion(): AutoRemediationSuggestion {
    const row: AutoRemediationSuggestion = suggestion([step()]);
    delete row.incidentId;
    row.alertId = ALERT_ID;
    return row;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * A FIX OF A PRIVATE INCIDENT OR ALERT (#9106, #9165): its pull request is
   * opened only through the record's owners, as approving the fix is; it
   * takes nothing of the record into the task; and the dialog is told the
   * record is private, so it can say the pull request leaves it out.
   */
  describe("a fix of a private record", () => {
    test("opening its pull request asks whether the person's permission reaches the record, as approving the fix does", async () => {
      await DeclaredCodeChanges.start({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        codeRepositoryId: REPOSITORY_ID,
      });

      const asked: {
        modelType: { name: string };
        type: DatabaseRequestType;
        recordService: { modelType: { new (): { tableName?: string } } };
        recordId: ObjectID;
        props: DatabaseCommonInteractionProps;
      } = reaches.mock.calls[0]![0] as never;

      expect(asked.modelType.name).toBe("RunbookExecution");
      expect(asked.type).toBe(DatabaseRequestType.Create);
      expect(new asked.recordService.modelType().tableName).toBe("Incident");
      expect(asked.recordId.toString()).toBe(INCIDENT_ID.toString());
      expect(asked.props).toBe(PROPS);

      // An alert's fix: the alert.
      rootRead.mockResolvedValue(alertsSuggestion());
      reaches.mockClear();

      await DeclaredCodeChanges.start({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        codeRepositoryId: REPOSITORY_ID,
      });

      expect(
        new (
          reaches.mock.calls[0]![0] as {
            recordService: { modelType: { new (): { tableName?: string } } };
          }
        ).recordService.modelType().tableName,
      ).toBe("Alert");
    });

    test("one its owners do not let is refused, saying why - before a task is started or one on its way is handed back", async () => {
      reaches.mockResolvedValue(false);
      // A task already on its way for the step: not handed back either.
      findRuns.mockResolvedValue([task({ status: AIRunStatus.Running })]);

      let refusal: unknown = null;

      try {
        await DeclaredCodeChanges.start({
          props: PROPS,
          tenantId: PROJECT_ID,
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
          codeRepositoryId: REPOSITORY_ID,
        });
      } catch (error) {
        refusal = error;
      }

      expect(refusal).toBeInstanceOf(NotAuthorizedException);
      expect((refusal as Error).message).toBe(
        `You do not have permission to ${OPEN_FIX_PULL_REQUEST_ACTION}. This incident is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.`,
      );
      expect(findRuns).not.toHaveBeenCalled();
      expect(startTask).not.toHaveBeenCalled();
      expect(gate).not.toHaveBeenCalled();
      expect(incidentFeed).not.toHaveBeenCalled();
    });

    test("its task is asked the change alone: nothing of the private record goes with it", async () => {
      recordIsPrivate = true;

      await DeclaredCodeChanges.start({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        codeRepositoryId: REPOSITORY_ID,
      });

      expect(incidentRead.mock.calls[0]![0]).toMatchObject({
        id: INCIDENT_ID,
        props: { isRoot: true },
      });
      // Nothing of the record is read into the task's context.
      expect(contextBuild).not.toHaveBeenCalled();
      expect(
        (startTask.mock.calls[0]![0] as { context: Array<unknown> }).context,
      ).toEqual([]);
      // The request still says what to change, and the task is still the fix's.
      expect(
        (startTask.mock.calls[0]![0] as { message: string }).message,
      ).toContain("Scale the ECS service web out to 4 tasks");
      expect(
        (
          startTask.mock.calls[0]![0] as {
            declaredCodeChange: { suggestionId: string };
          }
        ).declaredCodeChange.suggestionId,
      ).toBe(SUGGESTION_ID.toString());
    });

    test("a private alert's fix: nothing of the alert either", async () => {
      recordIsPrivate = true;
      rootRead.mockResolvedValue(alertsSuggestion());

      await DeclaredCodeChanges.start({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        codeRepositoryId: REPOSITORY_ID,
      });

      expect(alertRead).toHaveBeenCalled();
      expect(
        (startTask.mock.calls[0]![0] as { context: Array<unknown> }).context,
      ).toEqual([]);
    });

    test("the dialog is told the record is private, and of which kind; a public one's is told nothing", async () => {
      const ownerOf: () => Promise<DeclaredCodeOwnerJSON> =
        (): Promise<DeclaredCodeOwnerJSON> => {
          return DeclaredCodeChanges.getOwner({
            props: PROPS,
            tenantId: PROJECT_ID,
            suggestionId: SUGGESTION_ID.toString(),
            sequence: 1,
          });
        };

      expect(await ownerOf()).not.toHaveProperty("privateRecord");

      recordIsPrivate = true;

      expect((await ownerOf()).privateRecord).toBe("incident");

      rootRead.mockResolvedValue(alertsSuggestion());

      expect((await ownerOf()).privateRecord).toBe("alert");
    });
  });

  describe("getOwner", () => {
    test("the repositories that may hold the code, only the readable ones, the best chosen", async () => {
      const owner: DeclaredCodeOwnerJSON = await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      /*
       * Only the ones something points to (#11076): checkout-app, which
       * nothing does, is the dialog's search's to find - and there is a
       * repository to search for.
       */
      expect(owner).toEqual({
        sequence: 1,
        managedAsCode: "Terraform",
        codeKind: DeclaredCodeKind.Terraform,
        sentence: "Scale the ECS service web out to 4 tasks",
        target: { resourceType: "aws_ecs_service", attribute: "desired_count" },
        candidates: [
          {
            repositoryId: REPOSITORY_ID,
            name: "platform",
            fullName: "acme/platform",
            reason: DeclaredCodeOwnerReason.HasNamedFile,
            matchedPaths: ["web/main.tf"],
            isBest: true,
            canAsk: true,
          },
        ],
        hasRepository: true,
      });
      // The resource's own name and tags, and the code its tags name.
      expect(candidates.mock.calls[0]![0]).toMatchObject({
        projectId: PROJECT_ID,
        resource: {
          name: "web",
          tags: { team: "payments", "managed-by": "terraform" },
        },
      });
      /*
       * Whether they may ask, for the offered ones they may read - with
       * their own props, in one read, never one repository at a time.
       */
      expect(askable).toHaveBeenCalledTimes(1);
      expect(askable.mock.calls[0]![0]).toMatchObject({
        props: PROPS,
        projectId: PROJECT_ID,
        repositoryIds: [REPOSITORY_ID],
      });
      expect(canAsk).not.toHaveBeenCalled();
      // Read with the reader's own permissions.
      expect(userRead.mock.calls[0]![0]).toMatchObject({ props: PROPS });
      expect(readable.mock.calls[0]![0]).toMatchObject({ props: PROPS });
      /*
       * Readable or not is read by the ranked repositories' ids (#10764):
       * one past the project's first 500 by name is weighed like any other.
       */
      const asked: Array<string> = (
        readable.mock.calls[0]![0] as { repositoryIds: Array<string> }
      ).repositoryIds.map((id: string): string => {
        return id.toString();
      });

      expect(asked).toHaveLength(3);
      expect(asked.slice(0, 2)).toEqual([REPOSITORY_ID, OTHER_REPOSITORY_ID]);
      expect(targetRead.mock.calls[0]![0]).toMatchObject({
        providerResourceId: ECS,
        cloudAccountId: new ObjectID(CLOUD_ACCOUNT_ID),
      });
    });

    test.each([
      [
        "a step that is not there",
        2,
        DECLARED_CODE_STEP_NOT_FOUND_MESSAGE,
        [step()],
      ],
      [
        "a resource no code declares",
        1,
        DECLARED_CODE_NOT_DECLARED_MESSAGE,
        [step({ managedAsCode: undefined })],
      ],
      [
        "code no pull request can go to",
        1,
        DECLARED_CODE_NOT_DECLARED_MESSAGE,
        [step({ managedAsCode: "Ansible" })],
      ],
      [
        "a change the code does not declare",
        1,
        DECLARED_CODE_NOT_LASTING_MESSAGE,
        [step({ command: `cloud restart-service ${ECS}` })],
      ],
      [
        "a step that is not a cloud change",
        1,
        DECLARED_CODE_NOT_DECLARED_MESSAGE,
        [step({ resourceType: AiResourceType.DockerHost })],
      ],
    ])(
      "%s is refused",
      async (
        _name: string,
        sequence: number,
        message: string,
        commands: Array<AiRemediationCommand>,
      ) => {
        rootRead.mockResolvedValue(suggestion(commands));

        await expect(
          DeclaredCodeChanges.getOwner({
            props: PROPS,
            tenantId: PROJECT_ID,
            suggestionId: SUGGESTION_ID.toString(),
            sequence,
          }),
        ).rejects.toThrow(message);
        expect(candidates).not.toHaveBeenCalled();
      },
    );

    /*
     * #11076: every connected repository was listed - nothing pointing to
     * most of them - and asked about one at a time, three reads each.
     */
    test("of thousands of repositories nothing points to, none is listed or asked about: the dialog's search finds them", async () => {
      const unremarkable: Array<DeclaredCodeOwnerCandidate> = Array.from(
        { length: 10050 },
        (_: unknown, index: number): DeclaredCodeOwnerCandidate => {
          return candidate(
            `11076000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
            `service-${index + 1}`,
            DeclaredCodeOwnerReason.NoEvidence,
            0,
          );
        },
      );
      candidates.mockResolvedValue([
        candidate(
          REPOSITORY_ID,
          "platform",
          DeclaredCodeOwnerReason.HasNamedFile,
          65,
        ),
        ...unremarkable,
      ]);
      readable.mockImplementation(
        async (data: {
          repositoryIds: Array<ObjectID | string>;
        }): Promise<Array<CodeRepository>> => {
          return data.repositoryIds.map(
            (id: ObjectID | string): CodeRepository => {
              return codeRepository(id.toString(), "any");
            },
          );
        },
      );

      const owner: DeclaredCodeOwnerJSON = await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      expect(
        owner.candidates.map(
          (offered: DeclaredCodeOwnerCandidateJSON): string => {
            return offered.repositoryId;
          },
        ),
      ).toEqual([REPOSITORY_ID]);
      expect(owner.hasRepository).toBe(true);
      expect(askable).toHaveBeenCalledTimes(1);
      expect(
        (askable.mock.calls[0]![0] as { repositoryIds: Array<string> })
          .repositoryIds,
      ).toEqual([REPOSITORY_ID]);
      expect(canAsk).not.toHaveBeenCalled();
    });

    test("nothing points to any repository the reader may read: none offered, and still one to search for", async () => {
      candidates.mockResolvedValue([
        candidate(
          OTHER_REPOSITORY_ID,
          "checkout-app",
          DeclaredCodeOwnerReason.NoEvidence,
          0,
        ),
      ]);

      const owner: DeclaredCodeOwnerJSON = await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      expect(owner.candidates).toEqual([]);
      expect(owner.hasRepository).toBe(true);
    });

    test("no connected repository the reader may read: none offered, and none to search for", async () => {
      readable.mockResolvedValue([]);

      const owner: DeclaredCodeOwnerJSON = await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      expect(owner.candidates).toEqual([]);
      expect(owner.hasRepository).toBe(false);
    });

    test("an offered repository the reader may not ask AI in is offered as one they may not ask in", async () => {
      askable.mockResolvedValue(new Set<string>());

      const owner: DeclaredCodeOwnerJSON = await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      expect(owner.candidates).toHaveLength(1);
      expect(owner.candidates[0]!.canAsk).toBe(false);
    });

    test("a fix the reader may not read reads as missing", async () => {
      userRead.mockResolvedValue(null);

      await expect(
        DeclaredCodeChanges.getOwner({
          props: PROPS,
          tenantId: PROJECT_ID,
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
        }),
      ).rejects.toThrow(BadDataException);
      expect(rootRead).not.toHaveBeenCalled();
    });

    test("another tenant's fix reads as missing", async () => {
      rootRead.mockResolvedValue(null);

      await expect(
        DeclaredCodeChanges.getOwner({
          props: PROPS,
          tenantId: OTHER_PROJECT,
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
        }),
      ).rejects.toThrow("Auto-remediation suggestion not found");
      expect(
        (rootRead.mock.calls[0]![0] as { query: Record<string, unknown> })
          .query["projectId"],
      ).toEqual(OTHER_PROJECT);
    });

    test.each([[0], [-1], ["one"], [null], [1.5]])(
      "a sequence %j is refused",
      async (sequence: unknown) => {
        await expect(
          DeclaredCodeChanges.getOwner({
            props: PROPS,
            tenantId: PROJECT_ID,
            suggestionId: SUGGESTION_ID.toString(),
            sequence,
          }),
        ).rejects.toThrow("sequence must be a step of the fix.");
      },
    );

    test("a resource the inventory no longer lists is named from the command", async () => {
      targetRead.mockResolvedValue(null);

      await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      expect(candidates.mock.calls[0]![0]).toMatchObject({
        resource: { name: "web", tags: {} },
      });
    });
  });

  describe("start", () => {
    async function start(
      codeRepositoryId: unknown = REPOSITORY_ID,
    ): Promise<{ taskId: string; wasAlreadyAsked: boolean }> {
      return await DeclaredCodeChanges.start({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        codeRepositoryId,
      });
    }

    test("a Code task in the repository, asked as Code asks one, linked to the fix and its step", async () => {
      expect(await start()).toEqual({
        taskId: TASK_ID.toString(),
        wasAlreadyAsked: false,
      });

      expect(getRepository).toHaveBeenCalledWith({
        props: PROPS,
        projectId: PROJECT_ID,
        repositoryId: new ObjectID(REPOSITORY_ID),
      });
      expect(gate.mock.calls[0]![0]).toMatchObject({
        props: PROPS,
        projectId: PROJECT_ID,
        canAsk: true,
      });

      const asked: Record<string, unknown> = startTask.mock
        .calls[0]![0] as Record<string, unknown>;

      expect(asked["userId"]).toEqual(USER_ID);
      expect(asked["projectId"]).toEqual(PROJECT_ID);
      expect(asked["declaredCodeChange"]).toEqual({
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        resourceType: AiResourceType.AwsAccount,
        resourceId: CLOUD_ACCOUNT_ID,
        command: `cloud scale-out ${ECS} --count 4`,
        managedAsCode: "Terraform",
      });
      expect(String(asked["message"])).toContain(
        "In Terraform or OpenTofu, the value is most likely the `desired_count` of the `aws_ecs_service` that declares this resource: set it to 4.",
      );
      expect(String(asked["message"])).toContain(
        "OneUptime AI proposed this change",
      );
      // The incident, read as the person may read it, is the task's context.
      expect(contextBuild).toHaveBeenCalledWith({
        inputs: [
          { type: CodeTaskContextType.Incident, id: INCIDENT_ID.toString() },
        ],
        projectId: PROJECT_ID,
        props: PROPS,
      });
      expect(asked["context"]).toEqual([
        {
          type: CodeTaskContextType.Incident,
          label: "Incident #12",
          recordId: INCIDENT_ID.toString(),
        },
      ]);
    });

    test("the incident's feed, and so its channels, say who asked, with the task's link", async () => {
      await start();

      const item: Record<string, unknown> = incidentFeed.mock
        .calls[0]![0] as Record<string, unknown>;

      expect(item["incidentId"]).toEqual(INCIDENT_ID);
      expect(item["userId"]).toEqual(USER_ID);
      expect(item["workspaceNotification"]).toEqual({
        sendWorkspaceNotification: true,
        leadWithAuthor: true,
      });
      const markdown: string = String(item["feedInfoInMarkdown"]);

      expect(markdown).toContain(
        "asked OneUptime AI for a pull request to the Terraform code in acme/platform: Scale",
      );
      /*
       * The change names its resource, so the note names it once: it was
       * "...code that declares the ECS service web, in ...: Scale the ECS
       * service web ..." on a phone's three lines.
       */
      expect(markdown.split("service web").length - 1).toBe(1);
      expect(markdown).not.toContain("that declares");
      expect(markdown).toContain(`/code/tasks/${TASK_ID.toString()})`);
      expect(alertFeed).not.toHaveBeenCalled();
    });

    test("the note names the product as the installation does: it reaches Slack and Teams as written", async () => {
      jest
        .spyOn(ProductBrandingText, "getProductName")
        .mockReturnValue("Acme Ops");

      await start();

      const item: Record<string, unknown> = incidentFeed.mock
        .calls[0]![0] as Record<string, unknown>;

      expect(String(item["feedInfoInMarkdown"])).toContain(
        "asked Acme Ops AI for a pull request to the Terraform code in acme/platform",
      );
      expect(String(item["feedInfoInMarkdown"])).not.toContain("OneUptime");
    });

    test("a fix of an alert: the alert's feed", async () => {
      // An alert's fix: no incident (an optional field is never set to undefined).
      const alertId: ObjectID = ObjectID.generate();
      const row: AutoRemediationSuggestion = Object.assign(
        suggestion([step()]),
        { incidentId: undefined, alertId },
      );
      rootRead.mockResolvedValue(row);

      await start();

      expect(alertFeed).toHaveBeenCalledTimes(1);
      expect(incidentFeed).not.toHaveBeenCalled();
      expect(contextBuild.mock.calls[0]![0]).toMatchObject({
        inputs: [{ type: CodeTaskContextType.Alert, id: alertId.toString() }],
      });
    });

    test("a change that ran: the request says so, with the value it replaced", async () => {
      rootRead.mockResolvedValue(
        suggestion([
          step({
            execution: {
              status: AiRemediationCommandExecutionStatus.Succeeded,
              output: 'oneuptime-replaced: {"count":"2"}\nScaled.',
            },
          }),
        ]),
      );

      await start();

      expect(
        String(
          (startTask.mock.calls[0]![0] as Record<string, unknown>)["message"],
        ),
      ).toContain("OneUptime AI made this change on the live resource");
    });

    test("the same step asked again while its task is on its way: that task, nothing new", async () => {
      findRuns.mockResolvedValue([task({ status: AIRunStatus.Running })]);

      expect(await start()).toEqual({
        taskId: TASK_ID.toString(),
        wasAlreadyAsked: true,
      });
      expect(startTask).not.toHaveBeenCalled();
      expect(incidentFeed).not.toHaveBeenCalled();
    });

    test.each([
      [AIRunStatus.Error],
      [AIRunStatus.Cancelled],
      [AIRunStatus.Stale],
    ])(
      "a step whose task ended %s may be asked again",
      async (status: AIRunStatus) => {
        findRuns.mockResolvedValue([task({ status })]);

        expect((await start()).wasAlreadyAsked).toBe(false);
        expect(startTask).toHaveBeenCalledTimes(1);
      },
    );

    test("another step's task does not count", async () => {
      findRuns.mockResolvedValue([
        task({ status: AIRunStatus.Running, sequence: 2 }),
      ]);

      expect((await start()).wasAlreadyAsked).toBe(false);
    });

    test("Code's refusal stands: no task, no feed", async () => {
      gate.mockRejectedValue(
        new NotAuthorizedException("You may not ask AI here."),
      );

      await expect(start()).rejects.toThrow("You may not ask AI here.");
      expect(startTask).not.toHaveBeenCalled();
      expect(incidentFeed).not.toHaveBeenCalled();
    });

    test.each([[null], [""], ["not-an-id"], [42]])(
      "a repository %j is refused",
      async (value: unknown) => {
        await expect(start(value)).rejects.toThrow(
          "Choose the repository the pull request goes to.",
        );
        expect(startTask).not.toHaveBeenCalled();
      },
    );

    test("a record that cannot be read still asks: the request says what to change", async () => {
      contextBuild.mockRejectedValue(new Error("gone"));

      await start();

      expect(
        (startTask.mock.calls[0]![0] as Record<string, unknown>)["context"],
      ).toEqual([]);
    });

    /*
     * A FIX THAT DID NOT WORK AND WAS ROLLED BACK (#13500): its change is
     * not one to keep, so none of its steps is asked for in the code. The
     * fix's card offers none (#13481), and the server refuses one asked for
     * through the API by the same rule (isFixRolledBack): before anything,
     * so no task is started, none on its way is handed back, and the feed
     * says nothing.
     */
    type FixRollback = Pick<
      AiRemediationCommandPlan,
      "rollbackStatus" | "rollbackHeartbeatAt"
    >;

    // A step that ran, and the undo its rollback runs.
    function ranStep(
      rollbackExecution?: AiRemediationCommandExecutionStatus,
    ): AiRemediationCommand {
      return step({
        execution: { status: AiRemediationCommandExecutionStatus.Succeeded },
        rollbackCommand: `cloud scale-in ${ECS} --count 2`,
        ...(rollbackExecution
          ? { rollbackExecution: { status: rollbackExecution } }
          : {}),
      });
    }

    test.each([
      [
        "rolled back",
        ranStep(AiRemediationCommandExecutionStatus.Succeeded),
        { rollbackStatus: AiRemediationRollbackStatus.Completed },
      ],
      [
        "whose rollback failed, its change left to be undone by hand",
        ranStep(AiRemediationCommandExecutionStatus.Failed),
        { rollbackStatus: AiRemediationRollbackStatus.Failed },
      ],
      [
        "being rolled back: an undo under way",
        ranStep(AiRemediationCommandExecutionStatus.Running),
        { rollbackStatus: AiRemediationRollbackStatus.NotAttempted },
      ],
      [
        "being rolled back: the rollback beat before its first undo",
        ranStep(),
        { rollbackHeartbeatAt: "2026-12-07T10:05:00.000Z" },
      ],
    ])(
      "a step of a fix %s is refused, saying why - before a task is started or one on its way is handed back",
      async (
        _name: string,
        ran: AiRemediationCommand,
        rollback: FixRollback,
      ) => {
        rootRead.mockResolvedValue(suggestion([ran], rollback));
        // A task asked for before the rollback: not handed back either.
        findRuns.mockResolvedValue([task({ status: AIRunStatus.Running })]);

        let refusal: unknown = null;

        try {
          await start();
        } catch (error) {
          refusal = error;
        }

        expect(refusal).toBeInstanceOf(BadDataException);
        expect((refusal as Error).message).toBe(
          DECLARED_CODE_ROLLED_BACK_MESSAGE,
        );
        expect(findRuns).not.toHaveBeenCalled();
        expect(getRepository).not.toHaveBeenCalled();
        expect(gate).not.toHaveBeenCalled();
        expect(startTask).not.toHaveBeenCalled();
        expect(incidentFeed).not.toHaveBeenCalled();
      },
    );

    test("the refusal says what happened and what to do next, in a sentence", () => {
      expect(isErrorSentence(DECLARED_CODE_ROLLED_BACK_MESSAGE)).toBe(true);
      expect(DECLARED_CODE_ROLLED_BACK_MESSAGE).toBe(
        "This fix did not work and was rolled back, so no pull request is opened to keep its change. If you still want the change, ask for it in Code.",
      );
    });

    test.each([
      [
        "nothing of which was undone - its owner had put it back, or nothing has an undo",
        ranStep(),
        {
          rollbackStatus: AiRemediationRollbackStatus.NotApplicable,
          rollbackHeartbeatAt: "2026-12-07T10:05:00.000Z",
        },
      ],
      [
        "whose rollback was not attempted",
        ranStep(),
        { rollbackStatus: AiRemediationRollbackStatus.NotAttempted },
      ],
      ["still watched by its verification", ranStep(), {}],
      ["waiting for approval", step(), {}],
    ])(
      "a step of a fix %s is still asked for",
      async (
        _name: string,
        command: AiRemediationCommand,
        rollback: FixRollback,
      ) => {
        rootRead.mockResolvedValue(suggestion([command], rollback));

        expect(await start()).toEqual({
          taskId: TASK_ID.toString(),
          wasAlreadyAsked: false,
        });
        expect(startTask).toHaveBeenCalledTimes(1);
        expect(incidentFeed).toHaveBeenCalledTimes(1);
      },
    );
  });

  describe("list", () => {
    // The reader may read each step's task, unless a test says otherwise.
    let hiddenFrom: SpyInstance<typeof CodeTaskThread.findTasksHiddenFrom>;

    beforeEach(() => {
      hiddenFrom = jest
        .spyOn(CodeTaskThread, "findTasksHiddenFrom")
        .mockResolvedValue(new Set<string>());
    });

    async function list(): Promise<Array<Record<string, unknown>>> {
      return (
        await DeclaredCodeChanges.list({
          props: PROPS,
          tenantId: PROJECT_ID,
          suggestionId: SUGGESTION_ID.toString(),
        })
      ).changes as unknown as Array<Record<string, unknown>>;
    }

    /*
     * A step whose task a reply carried a private incident or alert into,
     * which the reader may not open, is read as the task's own page reads
     * it: it is there, and nothing of it is read or sent - not how it
     * stands, its repository, its pull request or its id.
     */
    test("a step's task hidden from the reader: there, and nothing of it", async () => {
      const second: ObjectID = ObjectID.generate();
      findRuns.mockResolvedValue([
        task({ status: AIRunStatus.Completed }),
        task({ id: second, status: AIRunStatus.Running, sequence: 2 }),
      ]);
      pullRequests.mockResolvedValue(shown(pullRequest(TASK_ID)));
      hiddenFrom.mockResolvedValue(
        new Set<string>([TASK_ID.toString().toLowerCase()]),
      );

      const changes: Array<Record<string, unknown>> = await list();

      expect(changes).toEqual([
        {
          sequence: 1,
          taskId: "",
          repositoryName: "",
          state: DeclaredCodeChangeState.Hidden,
        },
        {
          sequence: 2,
          taskId: second.toString(),
          repositoryName: "acme/platform",
          state: DeclaredCodeChangeState.Writing,
        },
      ]);
      expect(JSON.stringify(changes)).not.toContain(TASK_ID.toString());
      expect(JSON.stringify(changes)).not.toContain("pull/7");

      // Asked for this reader, of each step's newest task, in this tenant.
      expect(hiddenFrom).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        taskIds: [TASK_ID, second],
        reader: PROPS,
      });

      // Nothing more is read of the hidden one: its turns nor its pull request.
      for (const read of [replies, pullRequests]) {
        const asked: { taskIds: Array<ObjectID> } = read.mock
          .calls[0]![0] as never;
        expect(
          asked.taskIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        ).toEqual([second.toString()]);
      }
    });

    function pullRequest(
      runId: ObjectID,
      state: PullRequestState = PullRequestState.Open,
    ): AIAgentTaskPullRequest {
      const row: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
      row.aiRunId = runId;
      row.pullRequestUrl = URL.fromString(
        "https://github.com/acme/platform/pull/7",
      );
      row.pullRequestNumber = 7;
      row.pullRequestState = state;
      return row;
    }

    test("no tasks: nothing", async () => {
      expect(await list()).toEqual([]);
      // The fix's own tasks: its first turns, in this tenant.
      const query: Record<string, unknown> = (
        findRuns.mock.calls[0]![0] as {
          query: Record<string, unknown>;
        }
      ).query;
      expect(query["projectId"]).toEqual(PROJECT_ID);
      expect(query["triggeredByAutoRemediationSuggestionId"]).toEqual(
        SUGGESTION_ID,
      );
    });

    test.each([
      [AIRunStatus.Queued, false, DeclaredCodeChangeState.Writing],
      [AIRunStatus.Running, false, DeclaredCodeChangeState.Writing],
      [AIRunStatus.Completed, false, DeclaredCodeChangeState.Ended],
      // It stopped to ask the person: said apart from "nothing to change".
      [AIRunStatus.Completed, true, DeclaredCodeChangeState.WaitingForYou],
      [AIRunStatus.NoFixFound, false, DeclaredCodeChangeState.Ended],
      [AIRunStatus.Error, false, DeclaredCodeChangeState.Failed],
      [AIRunStatus.Cancelled, false, DeclaredCodeChangeState.Failed],
    ])(
      "a task %s (asking: %s) reads %s",
      async (
        status: AIRunStatus,
        needsUserInput: boolean,
        state: DeclaredCodeChangeState,
      ) => {
        findRuns.mockResolvedValue([task({ status, needsUserInput })]);

        expect(await list()).toEqual([
          {
            sequence: 1,
            taskId: TASK_ID.toString(),
            repositoryName: "acme/platform",
            state,
          },
        ]);
      },
    );

    // The pull request each task shows, by task (CodeTaskListRows).
    function shown(
      pullRequestOf: AIAgentTaskPullRequest,
    ): Map<string, AIAgentTaskPullRequest> {
      return new Map([[CodeTaskListRows.key(TASK_ID), pullRequestOf]]);
    }

    // The task's replies as read: how many, and the newest.
    function newestReply(
      newest: AIRun,
      count: number = 1,
    ): Map<string, CodeTaskRepliesRead> {
      return new Map([[CodeTaskListRows.key(TASK_ID), { count, newest }]]);
    }

    test("a task that opened a pull request reads opened, with its link", async () => {
      findRuns.mockResolvedValue([task({ status: AIRunStatus.Completed })]);
      pullRequests.mockResolvedValue(shown(pullRequest(TASK_ID)));

      expect(await list()).toEqual([
        {
          sequence: 1,
          taskId: TASK_ID.toString(),
          repositoryName: "acme/platform",
          state: DeclaredCodeChangeState.Opened,
          pullRequestUrl: "https://github.com/acme/platform/pull/7",
          pullRequestNumber: 7,
        },
      ]);
    });

    test("a pull request a reply opened is the task's", async () => {
      const replyId: ObjectID = ObjectID.generate();
      const reply: AIRun = new AIRun();
      reply.id = replyId;
      reply.codeTaskId = TASK_ID;
      reply.status = AIRunStatus.Running;
      findRuns.mockResolvedValue([task({ status: AIRunStatus.Completed })]);
      replies.mockResolvedValue(newestReply(reply));
      pullRequests.mockResolvedValue(shown(pullRequest(replyId)));

      expect((await list())[0]!["state"]).toBe(DeclaredCodeChangeState.Opened);
    });

    /*
     * A task kept open as a working thread for months: its newest turn says
     * how it stands, however many came before it. The list read a page of
     * tasks' replies oldest first, cut at 10,000 - so a task past that read
     * as it stood when its 10,000th reply was asked (issue #7131).
     */
    test.each([
      [AIRunStatus.Running, false, DeclaredCodeChangeState.Writing],
      [AIRunStatus.Completed, true, DeclaredCodeChangeState.WaitingForYou],
      [AIRunStatus.Error, false, DeclaredCodeChangeState.Failed],
    ])(
      "a task of 12,000 turns whose newest is %s (asking: %s) reads %s - not as its first turn stood",
      async (
        status: AIRunStatus,
        needsUserInput: boolean,
        state: DeclaredCodeChangeState,
      ) => {
        const newest: AIRun = new AIRun();
        newest.id = ObjectID.generate();
        newest.codeTaskId = TASK_ID;
        newest.status = status;
        newest.needsUserInput = needsUserInput;
        findRuns.mockResolvedValue([task({ status: AIRunStatus.Completed })]);
        replies.mockResolvedValue(newestReply(newest, 11999));

        expect((await list())[0]!["state"]).toBe(state);
      },
    );

    test("negative control: a task nobody replied to reads as its first turn stands - another task's newest turn is not its", async () => {
      const otherTask: ObjectID = ObjectID.generate();
      const othersNewest: AIRun = new AIRun();
      othersNewest.id = ObjectID.generate();
      othersNewest.codeTaskId = otherTask;
      othersNewest.status = AIRunStatus.Running;
      findRuns.mockResolvedValue([task({ status: AIRunStatus.Error })]);
      replies.mockResolvedValue(
        new Map([
          [CodeTaskListRows.key(otherTask), { count: 3, newest: othersNewest }],
        ]),
      );

      expect((await list())[0]!["state"]).toBe(DeclaredCodeChangeState.Failed);
    });

    test("each step's newest task is read per task, in this tenant - never every reply of every task", async () => {
      const older: ObjectID = ObjectID.generate();
      const second: ObjectID = ObjectID.generate();
      findRuns.mockResolvedValue([
        task({ status: AIRunStatus.Running }),
        task({ id: older, status: AIRunStatus.Error }),
        task({ id: second, status: AIRunStatus.Completed, sequence: 2 }),
      ]);

      await list();

      for (const read of [replies, pullRequests]) {
        expect(read).toHaveBeenCalledTimes(1);
        const asked: { projectId: ObjectID; taskIds: Array<ObjectID> } = read
          .mock.calls[0]![0] as never;
        expect(asked.projectId).toEqual(PROJECT_ID);
        // The step asked again is read; the older task it replaced is not.
        expect(
          asked.taskIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        ).toEqual([TASK_ID.toString(), second.toString()]);
      }

      // One read of runs: the fix's tasks. No reply is read one by one.
      expect(findRuns).toHaveBeenCalledTimes(1);
    });

    test("a reader who may not read the repository is not given the pull request", async () => {
      findRuns.mockResolvedValue([task({ status: AIRunStatus.Completed })]);
      pullRequests.mockResolvedValue(shown(pullRequest(TASK_ID)));
      readable.mockResolvedValue([]);

      expect(await list()).toEqual([
        {
          sequence: 1,
          taskId: TASK_ID.toString(),
          repositoryName: "",
          state: DeclaredCodeChangeState.Opened,
        },
      ]);
    });

    test("each step's newest task", async () => {
      const older: ObjectID = ObjectID.generate();
      findRuns.mockResolvedValue([
        task({ status: AIRunStatus.Running }),
        task({ id: older, status: AIRunStatus.Error }),
        task({
          id: ObjectID.generate(),
          status: AIRunStatus.Completed,
          sequence: 2,
        }),
      ]);

      const changes: Array<Record<string, unknown>> = await list();

      expect(
        changes.map((change: Record<string, unknown>) => {
          return [change["sequence"], change["taskId"], change["state"]];
        }),
      ).toEqual([
        [1, TASK_ID.toString(), DeclaredCodeChangeState.Writing],
        [2, expect.any(String), DeclaredCodeChangeState.Ended],
      ]);
    });

    test("a fix the reader may not read reads as missing", async () => {
      userRead.mockResolvedValue(null);

      await expect(list()).rejects.toThrow(BadDataException);
      expect(findRuns).not.toHaveBeenCalled();
    });
  });

  describe("onPullRequestOpened", () => {
    function linkedRun(data: { codeTaskId?: ObjectID } = {}): AIRun {
      const run: AIRun = task({ status: AIRunStatus.Completed });
      run.triggeredByAutoRemediationSuggestionId = SUGGESTION_ID;
      if (data.codeTaskId) {
        run.codeTaskId = data.codeTaskId;
      }
      return run;
    }

    test("a task asked from a fix: the pull request on the incident's feed and channels", async () => {
      findRun.mockResolvedValue(linkedRun());

      await DeclaredCodeChanges.onPullRequestOpened({
        projectId: PROJECT_ID,
        aiRunId: TASK_ID,
        pullRequestUrl: "https://github.com/acme/platform/pull/7",
        title: "Scale web to 4 tasks",
      });

      const item: Record<string, unknown> = incidentFeed.mock
        .calls[0]![0] as Record<string, unknown>;

      expect(String(item["feedInfoInMarkdown"])).toBe(
        "OneUptime AI opened a pull request to the Terraform code that declares the ECS service web, so the next apply keeps the fix: [Scale web to 4 tasks](https://github.com/acme/platform/pull/7)",
      );
      expect(item["workspaceNotification"]).toEqual({
        sendWorkspaceNotification: true,
        leadWithAuthor: false,
      });
      expect(item["userId"]).toBeUndefined();
    });

    test("the opened note names the product as the installation does", async () => {
      jest
        .spyOn(ProductBrandingText, "getProductName")
        .mockReturnValue("Acme Ops");
      findRun.mockResolvedValue(linkedRun());

      await DeclaredCodeChanges.onPullRequestOpened({
        projectId: PROJECT_ID,
        aiRunId: TASK_ID,
        pullRequestUrl: "https://github.com/acme/platform/pull/7",
        title: "Scale web to 4 tasks",
      });

      expect(
        String(
          (incidentFeed.mock.calls[0]![0] as Record<string, unknown>)[
            "feedInfoInMarkdown"
          ],
        ),
      ).toBe(
        "Acme Ops AI opened a pull request to the Terraform code that declares the ECS service web, so the next apply keeps the fix: [Scale web to 4 tasks](https://github.com/acme/platform/pull/7)",
      );
    });

    test("an address that is not a web one is named, never linked", async () => {
      findRun.mockResolvedValue(linkedRun());

      await DeclaredCodeChanges.onPullRequestOpened({
        projectId: PROJECT_ID,
        aiRunId: TASK_ID,
        pullRequestUrl: "javascript:alert(1)",
        title: "Scale web to 4 tasks",
      });

      const markdown: string = String(
        (incidentFeed.mock.calls[0]![0] as Record<string, unknown>)[
          "feedInfoInMarkdown"
        ],
      );

      expect(markdown).toContain(
        "so the next apply keeps the fix: Scale web to 4 tasks",
      );
      expect(markdown).not.toContain("javascript:");
    });

    test("a reply's pull request: read from its task's first turn", async () => {
      const replyId: ObjectID = ObjectID.generate();
      const reply: AIRun = new AIRun();
      reply.id = replyId;
      reply.codeTaskId = TASK_ID;
      findRun.mockImplementation(async (data: unknown) => {
        const id: unknown = (data as { query: Record<string, unknown> }).query[
          "_id"
        ];
        return id === replyId.toString() ? reply : linkedRun();
      });

      await DeclaredCodeChanges.onPullRequestOpened({
        projectId: PROJECT_ID,
        aiRunId: replyId,
        pullRequestUrl: "https://github.com/acme/platform/pull/8",
        title: "Scale web",
      });

      expect(incidentFeed).toHaveBeenCalledTimes(1);
    });

    test("any other task's pull request says nothing here", async () => {
      const run: AIRun = new AIRun();
      run.id = TASK_ID;
      findRun.mockResolvedValue(run);

      await DeclaredCodeChanges.onPullRequestOpened({
        projectId: PROJECT_ID,
        aiRunId: TASK_ID,
        pullRequestUrl: "https://github.com/acme/platform/pull/7",
        title: "Anything",
      });

      expect(incidentFeed).not.toHaveBeenCalled();
      expect(rootRead).not.toHaveBeenCalled();
    });

    test("never throws", async () => {
      findRun.mockRejectedValue(new Error("the database went away"));

      await expect(
        DeclaredCodeChanges.onPullRequestOpened({
          projectId: PROJECT_ID,
          aiRunId: TASK_ID,
          pullRequestUrl: "https://github.com/acme/platform/pull/7",
          title: "x",
        }),
      ).resolves.toBeUndefined();
    });

    test("a GitOps lasting-fix pull request posts a sync-aware feed note", async () => {
      const gitOpsRun: AIRun = new AIRun();
      gitOpsRun.id = TASK_ID;
      gitOpsRun.triggeredByAutoRemediationSuggestionId = SUGGESTION_ID;
      gitOpsRun.taskContext = {
        declaredCodeChange: {
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
          resourceType: "KubernetesCluster",
          resourceId: CLOUD_ACCOUNT_ID,
          command: "kubectl scale deployment/web --replicas=4 -n shop",
          managedAsCode: 'Argo CD Application "shop"',
        },
      } as never;
      findRun.mockResolvedValue(gitOpsRun);

      await DeclaredCodeChanges.onPullRequestOpened({
        projectId: PROJECT_ID,
        aiRunId: TASK_ID,
        pullRequestUrl: "https://github.com/acme/platform/pull/99",
        title: "Scale deployment/web replicas to 4",
      });

      const markdown: string = String(
        (incidentFeed.mock.calls[0]![0] as Record<string, unknown>)[
          "feedInfoInMarkdown"
        ],
      );
      expect(markdown).toContain('Argo CD Application "shop" manifests');
      expect(markdown).toContain("deployment/web");
      expect(markdown).toContain("so the next sync keeps the fix");
      expect(markdown).toContain(
        "[Scale deployment/web replicas to 4](https://github.com/acme/platform/pull/99)",
      );
    });
  });

  describe("Kubernetes GitOps steps (one-click approval)", () => {
    function gitOpsStep(
      overrides: Partial<AiRemediationCommand> = {},
    ): AiRemediationCommand {
      return {
        sequence: 1,
        stepType: RunbookStepType.Kubectl,
        runnerId: ObjectID.generate().toString(),
        runnerNameSnapshot: "kubernetes-agent/prod",
        kubernetesClusterId: CLOUD_ACCOUNT_ID,
        command: "kubectl scale deployment/web --replicas=4 -n shop",
        timeoutInMs: 60000,
        rationale: "Need more replicas",
        expectedEffect: "Latency drops",
        policyVerdict: AiRemediationCommandPolicyVerdict.RequiresApproval,
        gitOps: {
          controller: GitOpsController.ArgoCD,
          ownerKind: "Application",
          ownerName: "shop",
          evidence: "annotation argocd.argoproj.io/tracking-id",
          objectKind: "deployment",
          objectName: "web",
          objectNamespace: "shop",
          putsBack: true,
          reconcilesOnItsOwn: true,
          summary: 'Argo CD Application "shop" declares deployment/web ...',
        },
        ...overrides,
      } as AiRemediationCommand;
    }

    test("getOwner resolves GitOps repositories through DeclaredCodeOwner.findGitOpsCandidates", async () => {
      rootRead.mockResolvedValue(suggestion([gitOpsStep()]));
      const gitOpsCandidates: SpyInstance<
        typeof DeclaredCodeOwner.findGitOpsCandidates
      > = jest
        .spyOn(DeclaredCodeOwner, "findGitOpsCandidates")
        .mockResolvedValue([
          candidate(
            REPOSITORY_ID,
            "platform",
            DeclaredCodeOwnerReason.HasNamedFile,
            65,
          ),
        ]);

      const owner: DeclaredCodeOwnerJSON = await DeclaredCodeChanges.getOwner({
        props: PROPS,
        tenantId: PROJECT_ID,
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
      });

      expect(gitOpsCandidates).toHaveBeenCalledTimes(1);
      expect(owner.codeKind).toBe(DeclaredCodeKind.GitOps);
      expect(owner.managedAsCode).toBe('Argo CD Application "shop"');
      expect(owner.candidates[0]?.repositoryId).toBe(REPOSITORY_ID);
    });

    test("start redacts private incident context for GitOps steps and dedupes against any existing GitOps task on the suggestion", async () => {
      rootRead.mockResolvedValue(suggestion([gitOpsStep()]));
      recordIsPrivate = true;

      const started: { taskId: string; wasAlreadyAsked: boolean } =
        await DeclaredCodeChanges.start({
          props: PROPS,
          tenantId: PROJECT_ID,
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
          codeRepositoryId: REPOSITORY_ID,
        });

      expect(started).toEqual({
        taskId: TASK_ID.toString(),
        wasAlreadyAsked: false,
      });
      expect(contextBuild).not.toHaveBeenCalled();
      expect(startTask.mock.calls[0]![0].context).toEqual([]);
      expect(startTask.mock.calls[0]![0].message).toContain(
        "do not include private incident or alert details",
      );

      // Dedupe: a second GitOps step on the same suggestion returns the existing task.
      const existingGitOpsTask: AIRun = new AIRun();
      existingGitOpsTask.id = TASK_ID;
      existingGitOpsTask.status = AIRunStatus.Running;
      existingGitOpsTask.taskContext = {
        declaredCodeChange: {
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
          resourceType: "KubernetesCluster",
          resourceId: CLOUD_ACCOUNT_ID,
          command: "kubectl scale deployment/web --replicas=4 -n shop",
          managedAsCode: 'Argo CD Application "shop"',
        },
      } as never;
      findRuns.mockResolvedValue([existingGitOpsTask]);
      rootRead.mockResolvedValue(
        suggestion([gitOpsStep({ sequence: 1 }), gitOpsStep({ sequence: 2 })]),
      );

      const deduped: { taskId: string; wasAlreadyAsked: boolean } =
        await DeclaredCodeChanges.start({
          props: PROPS,
          tenantId: PROJECT_ID,
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 2,
          codeRepositoryId: REPOSITORY_ID,
        });

      expect(deduped).toEqual({
        taskId: TASK_ID.toString(),
        wasAlreadyAsked: true,
      });
      expect(startTask).toHaveBeenCalledTimes(1);
    });

    /*
     * The step the card's line hides under a fix that was rolled back
     * (#13481) is refused through the API too (#13500); one its owner put
     * back, nothing of the fix undone, is still asked for.
     */
    test("start refuses a GitOps step of a fix that was rolled back, and still asks for one its owner put back", async () => {
      const ran: Partial<AiRemediationCommand> = {
        execution: { status: AiRemediationCommandExecutionStatus.Succeeded },
        rollbackCommand: "kubectl scale deployment/web --replicas=2 -n shop",
      };
      const ask: () => Promise<{
        taskId: string;
        wasAlreadyAsked: boolean;
      }> = (): Promise<{ taskId: string; wasAlreadyAsked: boolean }> => {
        return DeclaredCodeChanges.start({
          props: PROPS,
          tenantId: PROJECT_ID,
          suggestionId: SUGGESTION_ID.toString(),
          sequence: 1,
          codeRepositoryId: REPOSITORY_ID,
        });
      };

      rootRead.mockResolvedValue(
        suggestion(
          [
            gitOpsStep({
              ...ran,
              rollbackExecution: {
                status: AiRemediationCommandExecutionStatus.Succeeded,
              },
            }),
          ],
          { rollbackStatus: AiRemediationRollbackStatus.Completed },
        ),
      );

      await expect(ask()).rejects.toThrow(DECLARED_CODE_ROLLED_BACK_MESSAGE);
      expect(startTask).not.toHaveBeenCalled();

      rootRead.mockResolvedValue(
        suggestion(
          [
            gitOpsStep({
              ...ran,
              revertWatch: {
                kind: "deployment",
                name: "web",
                namespace: "shop",
                fields: [{ path: "spec.replicas", before: "2", after: "4" }],
                capturedAt: "2026-12-07T10:00:00.000Z",
                putBackAt: "2026-12-07T10:02:00.000Z",
                putBackFields: ["spec.replicas"],
              },
            }),
          ],
          { rollbackStatus: AiRemediationRollbackStatus.NotApplicable },
        ),
      );

      expect(await ask()).toEqual({
        taskId: TASK_ID.toString(),
        wasAlreadyAsked: false,
      });
      expect(startTask).toHaveBeenCalledTimes(1);
    });
  });
});
