import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../../Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "../../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Incident from "../../../../../Models/DatabaseModels/Incident";
import Project from "../../../../../Models/DatabaseModels/Project";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../../Server/Infrastructure/Semaphore";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AlertFeedService from "../../../../../Server/Services/AlertFeedService";
import AlertService from "../../../../../Server/Services/AlertService";
import AutoRemediationSuggestionService from "../../../../../Server/Services/AutoRemediationSuggestionService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import IncidentFeedService from "../../../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import OpenPullRequestCap from "../../../../../Server/Utils/AI/CodeFix/OpenPullRequestCap";
import CodeTaskContextBuilder from "../../../../../Server/Utils/AI/CodeTask/CodeTaskContextBuilder";
import CodeTaskGate from "../../../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskRuns from "../../../../../Server/Utils/AI/CodeTask/CodeTaskRuns";
import DeclaredCodeOwner, {
  DeclaredCodeOwnerCandidate,
} from "../../../../../Server/Utils/AI/Remediation/DeclaredCodeOwner";
import GitOpsInspector from "../../../../../Server/Utils/AI/Remediation/GitOpsInspector";
import GitOpsLastingFixTrigger, {
  GitOpsLastingFixOutcomeKind,
  GitOpsLastingFixSkipReason,
  GitOpsLastingFixTriggerResult,
  LASTING_FIX_WAITS_FOR_VERIFICATION_REASON,
} from "../../../../../Server/Utils/AI/Remediation/GitOpsLastingFixTrigger";
import RemediationCodeRepositories from "../../../../../Server/Utils/AI/Remediation/RemediationCodeRepositories";
import RemediationRulePullRequests from "../../../../../Server/Utils/AI/SRE/RemediationRulePullRequests";
import CommandPlanExecutor from "../../../../../Server/Utils/AutoRemediation/CommandPlanExecutor";
import { DECLARED_CODE_ROLLED_BACK_MESSAGE } from "../../../../../Server/Utils/AutoRemediation/DeclaredCodeChanges";
import logger from "../../../../../Server/Utils/Logger";
import ServerProducts from "../../../../../Server/Utils/ServerProducts/ServerProducts";
import AIRunStatus from "../../../../../Types/AI/AIRunStatus";
import {
  CodeTaskBlockerType,
  CodeTaskContextType,
} from "../../../../../Types/AI/CodeTask";
import {
  AiRemediationCommand,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationCommandPolicyVerdict,
  AiRemediationRollbackStatus,
} from "../../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import {
  AiRemediationCommandGitOps,
  AiRemediationGitOpsLastingFix,
  AiRemediationGitOpsLastingFixStatus,
  AiRemediationGitOpsLastingFixTriggerReason,
  AiRemediationRevertWatch,
  GitOpsController,
} from "../../../../../Types/AutoRemediation/AiRemediationGitOps";
import AutoRemediationVerificationStatus from "../../../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import {
  EVERY_CODE_REPOSITORY,
  NO_CODE_REPOSITORY,
} from "../../../../../Types/CodeRepository/CodeRepositoryAllowance";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { ServerProductOffReason } from "../../../../../Types/Product/ServerProducts";
import RunbookStepType from "../../../../../Types/Runbook/RunbookStepType";
import { DeclaredCodeOwnerReason } from "../../../../../Utils/AiRemediation/DeclaredCodeChange";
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
 * Server/Utils/AI/Remediation/GitOpsLastingFixTrigger — auto-proposing and
 * auto-enqueueing lasting GitOps manifest/Helm/Kustomize pull requests when:
 *
 *   - RemediationVerifier observes controller drift (putBackAt) for Argo CD,
 *     Flux, Helm, or an unmarked controller;
 *   - GitOpsInspector flags a declared-field kubectl mutation as temporary
 *     (Argo CD or Flux reconciles it back on its own);
 *   - deduplicating strictly to at most 1 GitOps PR per remediation
 *     suggestion (across DB tasks, persisted plan links, multi-step plans,
 *     and temporary-mutation + putBackAt);
 *   - redacting private incidents and private alerts (including fail-closed
 *     redaction when the record cannot be read);
 *   - failing closed when no GitOps repository matches, when only a non-GitOps
 *     repository is connected, when two GitOps repos tie ambiguously, when AI
 *     or Code is disabled, or when rule allowances exclude all repositories;
 *   - opening a pull request on its own only once the fix's verification has
 *     ended, and never for a fix that was rolled back (#13500): before then
 *     it is only proposed, for a person to open from the fix's card.
 *
 * Unless a test says otherwise, the suggestion the trigger reads again is one
 * whose verification ended (verified), its plan the one it was handed.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SUGGESTION_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const ALERT_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const CLUSTER_ID: string = "55555555-5555-4555-8555-555555555555";
const RUNNER_ID: string = "66666666-6666-4666-8666-666666666666";
const GITOPS_REPO_ID: string = "77777777-7777-4777-8777-777777777777";
const OTHER_REPO_ID: string = "88888888-8888-4888-8888-888888888888";
const TASK_ID: ObjectID = new ObjectID("99999999-9999-4999-8999-999999999999");
const RULE_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const LLM_PROVIDER_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);

const SCALE_COMMAND: string =
  "kubectl scale deployment/web --replicas=4 -n shop";

const ARGO_GITOPS: AiRemediationCommandGitOps = {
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
};

const FLUX_KUSTOMIZATION_GITOPS: AiRemediationCommandGitOps = {
  controller: GitOpsController.Flux,
  ownerKind: "Kustomization",
  ownerName: "apps",
  ownerNamespace: "flux-system",
  evidence: "label kustomize.toolkit.fluxcd.io/name",
  objectKind: "deployment",
  objectName: "web",
  objectNamespace: "shop",
  putsBack: true,
  reconcilesOnItsOwn: true,
  summary: 'Flux Kustomization "apps" declares deployment/web ...',
};

const FLUX_HELMRELEASE_GITOPS: AiRemediationCommandGitOps = {
  controller: GitOpsController.Flux,
  ownerKind: "HelmRelease",
  ownerName: "shop-web",
  ownerNamespace: "flux-system",
  evidence: "label helm.toolkit.fluxcd.io/name",
  objectKind: "deployment",
  objectName: "web",
  objectNamespace: "shop",
  putsBack: true,
  reconcilesOnItsOwn: true,
  summary: 'Flux HelmRelease "shop-web" declares deployment/web ...',
};

const HELM_GITOPS: AiRemediationCommandGitOps = {
  controller: GitOpsController.Helm,
  ownerKind: "release",
  ownerName: "shop",
  ownerNamespace: "shop",
  evidence: "annotation meta.helm.sh/release-name",
  objectKind: "deployment",
  objectName: "web",
  objectNamespace: "shop",
  putsBack: true,
  reconcilesOnItsOwn: false,
  summary: 'Helm release "shop" declares deployment/web ...',
};

function makeWatch(
  overrides: Partial<AiRemediationRevertWatch> = {},
): AiRemediationRevertWatch {
  return {
    kind: "deployment",
    name: "web",
    namespace: "shop",
    fields: [{ path: "spec.replicas", before: "2", after: "4" }],
    capturedAt: "2026-12-07T10:00:00.000Z",
    lastCheckedAt: "2026-12-07T10:02:00.000Z",
    putBackAt: "2026-12-07T10:02:00.000Z",
    putBackFields: ["spec.replicas"],
    ...overrides,
  };
}

function makeCommand(
  overrides: Partial<AiRemediationCommand> = {},
): AiRemediationCommand {
  return {
    sequence: 1,
    stepType: RunbookStepType.Kubectl,
    runnerId: RUNNER_ID,
    runnerNameSnapshot: "kubernetes-agent/prod",
    kubernetesClusterId: CLUSTER_ID,
    kubernetesClusterNameSnapshot: "prod",
    command: SCALE_COMMAND,
    timeoutInMs: 60000,
    rationale: "SECRET_PRIVATE_INCIDENT_RATIONALE_DO_NOT_LEAK",
    expectedEffect: "SECRET_PRIVATE_EFFECT_DO_NOT_LEAK",
    policyVerdict: AiRemediationCommandPolicyVerdict.RequiresApproval,
    gitOps: ARGO_GITOPS,
    execution: {
      status: AiRemediationCommandExecutionStatus.Succeeded,
      exitCode: 0,
    },
    ...overrides,
  };
}

function makeSuggestion(
  commands: Array<AiRemediationCommand>,
  overrides: {
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    autoRemediationRuleId?: ObjectID | undefined;
  } = {},
): AutoRemediationSuggestion {
  const suggestion: AutoRemediationSuggestion = new AutoRemediationSuggestion();
  suggestion.id = SUGGESTION_ID;
  suggestion.projectId = PROJECT_ID;
  suggestion.incidentId = INCIDENT_ID;
  suggestion.commandPlan = { commands } as unknown as JSONObject;
  if ("incidentId" in overrides) {
    if (overrides.incidentId) {
      suggestion.incidentId = overrides.incidentId;
    } else {
      delete suggestion.incidentId;
    }
  }
  if (overrides.alertId) {
    suggestion.alertId = overrides.alertId;
  }
  if (overrides.autoRemediationRuleId) {
    suggestion.autoRemediationRuleId = overrides.autoRemediationRuleId;
  }
  return suggestion;
}

/*
 * The suggestion as the trigger reads it again under its lock: its
 * verification - verified, unless a test says - and its plan, when a test
 * stores one (otherwise the trigger uses the plan it was handed).
 */
function makeStoredSuggestion(
  stored: {
    verificationStatus?: AutoRemediationVerificationStatus | undefined;
    plan?: AiRemediationCommandPlan | undefined;
  } = {},
): AutoRemediationSuggestion {
  const suggestion: AutoRemediationSuggestion = new AutoRemediationSuggestion();
  suggestion.id = SUGGESTION_ID;
  suggestion.projectId = PROJECT_ID;

  const verificationStatus: AutoRemediationVerificationStatus | undefined =
    "verificationStatus" in stored
      ? stored.verificationStatus
      : AutoRemediationVerificationStatus.Verified;

  if (verificationStatus) {
    suggestion.verificationStatus = verificationStatus;
  }

  if (stored.plan) {
    suggestion.commandPlan = JSON.parse(
      JSON.stringify(stored.plan),
    ) as JSONObject;
  }

  return suggestion;
}

function makeCandidate(data: {
  id?: string;
  name?: string;
  reason?: DeclaredCodeOwnerReason;
  score?: number;
  matchedPaths?: Array<string>;
}): DeclaredCodeOwnerCandidate {
  const name: string = data.name || "k8s-gitops";
  return {
    repository: {
      id: data.id || GITOPS_REPO_ID,
      name,
      organizationName: "acme",
      repositoryName: name,
      mainBranchName: "main",
      gitHubAppInstallationId: "12345",
    },
    reason: data.reason || DeclaredCodeOwnerReason.HasNamedFile,
    matchedPaths: data.matchedPaths ?? ["argocd/shop/deployment.yaml"],
    score: data.score ?? 65,
  };
}

function makeCodeRepository(
  id: string = GITOPS_REPO_ID,
  name: string = "k8s-gitops",
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo.id = new ObjectID(id);
  repo.name = name;
  repo.organizationName = "acme";
  repo.repositoryName = name;
  return repo;
}

function makeExistingTask(data: {
  id?: ObjectID;
  status: AIRunStatus;
  sequence?: number;
}): AIRun {
  const run: AIRun = new AIRun();
  run.id = data.id || TASK_ID;
  run.status = data.status;
  run.codeRepositoryId = new ObjectID(GITOPS_REPO_ID);
  run.taskContext = {
    declaredCodeChange: {
      suggestionId: SUGGESTION_ID.toString(),
      sequence: data.sequence || 1,
      resourceType: "KubernetesCluster",
      resourceId: CLUSTER_ID,
      command: SCALE_COMMAND,
      managedAsCode: 'Argo CD Application "shop"',
    },
  };
  return run;
}

describe("GitOpsLastingFixTrigger", () => {
  let findRuns: SpyInstance<typeof AIRunService.findBy>;
  let findSuggestion: SpyInstance<
    typeof AutoRemediationSuggestionService.findOneBy
  >;
  let findProject: SpyInstance<typeof ProjectService.findOneById>;
  let getCurrentPlan: SpyInstance<typeof ProjectService.getCurrentPlan>;
  let getRules: SpyInstance<
    typeof RemediationRulePullRequests.getRulesForSignal
  >;
  let findGitOpsCandidates: SpyInstance<
    typeof DeclaredCodeOwner.findGitOpsCandidates
  >;
  let findRepository: SpyInstance<typeof CodeRepositoryService.findOneBy>;
  let getBlocker: SpyInstance<typeof CodeTaskGate.getBlocker>;
  let checkPrCap: SpyInstance<typeof OpenPullRequestCap.checkForRepository>;
  let findIncident: SpyInstance<typeof IncidentService.findOneById>;
  let findAlert: SpyInstance<typeof AlertService.findOneById>;
  let buildContext: SpyInstance<typeof CodeTaskContextBuilder.build>;
  let startTask: SpyInstance<typeof CodeTaskRuns.startForDeclaredCodeChange>;
  let recordLastingFix: SpyInstance<
    typeof CommandPlanExecutor.recordGitOpsLastingFix
  >;
  let postIncidentFeed: SpyInstance<
    typeof IncidentFeedService.createIncidentFeedItem
  >;
  let postAlertFeed: SpyInstance<typeof AlertFeedService.createAlertFeedItem>;
  let productOff: SpyInstance<typeof ServerProducts.getOffReasonOfServerWork>;

  beforeEach(() => {
    jest.spyOn(logger, "debug").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    jest
      .spyOn(Semaphore, "lock")
      .mockResolvedValue({ id: "lock-1" } as unknown as SemaphoreMutex);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);

    findRuns = jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    findSuggestion = jest
      .spyOn(AutoRemediationSuggestionService, "findOneBy")
      .mockResolvedValue(makeStoredSuggestion());
    productOff = jest
      .spyOn(ServerProducts, "getOffReasonOfServerWork")
      .mockResolvedValue(null);
    findProject = jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      enableAi: true,
      enableAutomaticIncidentRemediation: true,
      enableAutomaticAlertRemediation: true,
    } as unknown as Project);
    getCurrentPlan = jest
      .spyOn(ProjectService, "getCurrentPlan")
      .mockResolvedValue({ plan: null, isSubscriptionUnpaid: false });
    getRules = jest
      .spyOn(RemediationRulePullRequests, "getRulesForSignal")
      .mockResolvedValue({
        rulesSetUp: false,
        matchingRules: [],
      });
    findGitOpsCandidates = jest
      .spyOn(DeclaredCodeOwner, "findGitOpsCandidates")
      .mockResolvedValue([makeCandidate({})]);
    findRepository = jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeCodeRepository());
    getBlocker = jest.spyOn(CodeTaskGate, "getBlocker").mockResolvedValue(null);
    checkPrCap = jest
      .spyOn(OpenPullRequestCap, "checkForRepository")
      .mockResolvedValue({
        allowed: true,
        limit: null,
        paused: false,
        openCount: 0,
      });
    findIncident = jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue({
        id: INCIDENT_ID,
        isPrivate: false,
      } as unknown as Incident);
    findAlert = jest.spyOn(AlertService, "findOneById").mockResolvedValue({
      id: ALERT_ID,
      isPrivate: false,
    } as unknown as Alert);
    buildContext = jest
      .spyOn(CodeTaskContextBuilder, "build")
      .mockResolvedValue([
        {
          type: CodeTaskContextType.Incident,
          recordId: INCIDENT_ID.toString(),
          label: "Incident #42: Checkout latency",
          snapshot: "Incident #42: Checkout latency",
        },
      ]);
    startTask = jest
      .spyOn(CodeTaskRuns, "startForDeclaredCodeChange")
      .mockResolvedValue({ id: TASK_ID } as unknown as AIRun);
    recordLastingFix = jest
      .spyOn(CommandPlanExecutor, "recordGitOpsLastingFix")
      .mockResolvedValue(undefined);
    postIncidentFeed = jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    postAlertFeed = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("Argo CD and Flux putBackAt triggering GitOps repo resolution and PR enqueue", () => {
    test("Argo CD putBackAt resolves owning GitOps repo, enqueues Code task linked to suggestion, records link, and posts feed note", async () => {
      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Enqueued,
        taskId: TASK_ID.toString(),
        repositoryId: GITOPS_REPO_ID,
        repositoryFullName: "acme/k8s-gitops",
        sequence: 1,
        redactedPrivateRecord: false,
      });

      expect(findGitOpsCandidates).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        gitOps: ARGO_GITOPS,
        watch,
        allowedRepositoryIds: null,
      });

      expect(startTask).toHaveBeenCalledTimes(1);
      const startArgs: Parameters<
        typeof CodeTaskRuns.startForDeclaredCodeChange
      >[0] = startTask.mock.calls[0]![0];
      expect(startArgs.projectId).toEqual(PROJECT_ID);
      expect(startArgs.repository.id?.toString()).toBe(GITOPS_REPO_ID);
      expect(startArgs.declaredCodeChange).toEqual({
        suggestionId: SUGGESTION_ID.toString(),
        sequence: 1,
        resourceType: "KubernetesCluster",
        resourceId: CLUSTER_ID,
        command: SCALE_COMMAND,
        managedAsCode: 'Argo CD Application "shop"',
      });
      expect(startArgs.message).toContain('Argo CD Application "shop"');
      expect(startArgs.message).toContain("spec.replicas");
      expect(startArgs.message).toContain("reverted by controller");
      expect(startArgs.message).toContain("argocd/shop/deployment.yaml");
      expect(startArgs.context).toHaveLength(1);
      expect(startArgs.context[0]!.type).toBe(CodeTaskContextType.Incident);

      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          suggestionId: SUGGESTION_ID,
          sequence: 1,
          lastingFix: expect.objectContaining({
            status: AiRemediationGitOpsLastingFixStatus.Enqueued,
            triggerReason:
              AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack,
            repositoryId: GITOPS_REPO_ID,
            repositoryFullName: "acme/k8s-gitops",
            taskId: TASK_ID.toString(),
          }),
        }),
      );

      expect(postIncidentFeed).toHaveBeenCalledTimes(1);
      const feedMarkdown: string = String(
        (postIncidentFeed.mock.calls[0]![0] as { feedInfoInMarkdown: string })
          .feedInfoInMarkdown,
      );
      expect(feedMarkdown).toContain("acme/k8s-gitops");
      expect(feedMarkdown).toContain("View the task");
    });

    test("Flux Kustomization putBackAt resolves owning GitOps repo and enqueues PR for an alert", async () => {
      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        gitOps: FLUX_KUSTOMIZATION_GITOPS,
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command], {
        incidentId: undefined,
        alertId: ALERT_ID,
      });
      findGitOpsCandidates.mockResolvedValue([
        makeCandidate({
          name: "flux-fleet",
          matchedPaths: ["clusters/prod/apps/kustomization.yaml"],
        }),
      ]);
      findRepository.mockResolvedValue(
        makeCodeRepository(GITOPS_REPO_ID, "flux-fleet"),
      );
      buildContext.mockResolvedValue([
        {
          type: CodeTaskContextType.Alert,
          recordId: ALERT_ID.toString(),
          label: "Alert #9: Pod OOM",
          snapshot: "Alert #9: Pod OOM",
        },
      ]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(result.repositoryFullName).toBe("acme/flux-fleet");
      expect(startTask.mock.calls[0]![0].declaredCodeChange.managedAsCode).toBe(
        'Flux Kustomization "apps" (namespace flux-system)',
      );
      expect(startTask.mock.calls[0]![0].message).toContain(
        "clusters/prod/apps/kustomization.yaml",
      );
      expect(postAlertFeed).toHaveBeenCalledTimes(1);
      expect(postIncidentFeed).not.toHaveBeenCalled();
    });

    test("Flux HelmRelease putBackAt includes HelmRelease context and rule-picked LLM provider", async () => {
      getRules.mockResolvedValue({
        rulesSetUp: true,
        matchingRules: [
          {
            name: "Prod rule",
            openCodeFixPullRequests: true,
            llmProviderId: LLM_PROVIDER_ID.toString(),
          },
        ],
      });
      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        gitOps: FLUX_HELMRELEASE_GITOPS,
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(startTask.mock.calls[0]![0].llmProviderId).toEqual(
        LLM_PROVIDER_ID,
      );
      expect(startTask.mock.calls[0]![0].message).toContain("HelmRelease");
    });

    test("skips putBackAt trigger when revertWatch has no putBackAt timestamp", async () => {
      const watch: AiRemediationRevertWatch = makeWatch({
        putBackAt: undefined,
        putBackFields: undefined,
      });
      const command: AiRemediationCommand = makeCommand({
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NotEligible,
      });
      expect(findGitOpsCandidates).not.toHaveBeenCalled();
      expect(startTask).not.toHaveBeenCalled();
    });
  });

  describe("temporary-mutation detection triggering proposal or enqueue", () => {
    test("Argo CD temporary mutation that ran enqueues lasting GitOps PR once its verification ended, when automatic fix PRs are enabled", async () => {
      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
      });
      const plan: AiRemediationCommandPlan = { commands: [command] };
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          plan,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Enqueued,
        taskId: TASK_ID.toString(),
        repositoryId: GITOPS_REPO_ID,
        repositoryFullName: "acme/k8s-gitops",
        sequence: 1,
        redactedPrivateRecord: false,
      });
      expect(startTask).toHaveBeenCalledTimes(1);
      expect(startTask.mock.calls[0]![0].message).toContain(
        "ran `kubectl scale deployment/web --replicas=4 -n shop`",
      );
      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          lastingFix: expect.objectContaining({
            status: AiRemediationGitOpsLastingFixStatus.Enqueued,
            triggerReason:
              AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
          }),
        }),
      );
    });

    test("Flux temporary mutation proposes lasting GitOps PR on Remediation card when automatic fixing is off", async () => {
      findProject.mockResolvedValue({
        id: PROJECT_ID,
        enableAi: true,
        enableAutomaticIncidentRemediation: false,
      } as unknown as Project);

      const command: AiRemediationCommand = makeCommand({
        gitOps: FLUX_KUSTOMIZATION_GITOPS,
        execution: undefined,
      });
      const plan: AiRemediationCommandPlan = { commands: [command] };
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          plan,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Proposed);
      expect(result.repositoryId).toBe(GITOPS_REPO_ID);
      expect(result.repositoryFullName).toBe("acme/k8s-gitops");
      expect(result.proposalReason).toContain("fixing new incidents");
      expect(startTask).not.toHaveBeenCalled();

      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          suggestionId: SUGGESTION_ID,
          sequence: 1,
          lastingFix: expect.objectContaining({
            status: AiRemediationGitOpsLastingFixStatus.Proposed,
            triggerReason:
              AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
            repositoryId: GITOPS_REPO_ID,
            repositoryFullName: "acme/k8s-gitops",
          }),
        }),
      );

      expect(postIncidentFeed).toHaveBeenCalledTimes(1);
      const feedMarkdown: string = String(
        (postIncidentFeed.mock.calls[0]![0] as { feedInfoInMarkdown: string })
          .feedInfoInMarkdown,
      );
      expect(feedMarkdown).toContain("acme/k8s-gitops");
      expect(feedMarkdown).toContain("approve the lasting GitOps pull request");
    });

    test("proposes lasting GitOps PR when CodeTaskGate blocks auto-enqueue (e.g., no Runner online)", async () => {
      getBlocker.mockResolvedValue({
        type: CodeTaskBlockerType.RunnerNotOnline,
        message: "No Runner is online to work in this repository.",
      });

      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Proposed);
      expect(result.proposalReason).toContain("No Runner is online");
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).toHaveBeenCalledTimes(1);
    });

    test("proposes lasting GitOps PR when repository is at its open AI PR cap", async () => {
      checkPrCap.mockResolvedValue({
        allowed: false,
        limit: 3,
        paused: false,
        openCount: 3,
      });

      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Proposed);
      expect(result.proposalReason).toContain("pull request cap");
      expect(startTask).not.toHaveBeenCalled();
    });

    test("ignores Helm (reconcilesOnItsOwn=false) and non-reverting Argo CD changes (putsBack=false) for temporary-mutation trigger", async () => {
      expect(GitOpsInspector.isTemporaryGitOpsMutation(HELM_GITOPS)).toBe(
        false,
      );
      expect(
        GitOpsInspector.isTemporaryGitOpsMutation({
          ...ARGO_GITOPS,
          putsBack: false,
        }),
      ).toBe(false);

      const helmCommand: AiRemediationCommand = makeCommand({
        gitOps: HELM_GITOPS,
      });
      const restartCommand: AiRemediationCommand = makeCommand({
        sequence: 2,
        command: "kubectl rollout restart deployment/web -n shop",
        gitOps: { ...ARGO_GITOPS, putsBack: false },
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([
        helmCommand,
        restartCommand,
      ]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          plan: { commands: [helmCommand, restartCommand] },
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NotEligible,
      });
      expect(findGitOpsCandidates).not.toHaveBeenCalled();
    });
  });

  describe("dedupe: at most 1 GitOps PR per remediation suggestion", () => {
    test("dedupes when a Queued, Running, or Completed CodeFix task already exists for the suggestion (even for another step)", async () => {
      for (const status of [
        AIRunStatus.Queued,
        AIRunStatus.Running,
        AIRunStatus.Completed,
      ]) {
        findRuns.mockResolvedValue([makeExistingTask({ status, sequence: 1 })]);

        const step2: AiRemediationCommand = makeCommand({
          sequence: 2,
          gitOps: FLUX_KUSTOMIZATION_GITOPS,
          revertWatch: makeWatch(),
        });
        const suggestion: AutoRemediationSuggestion = makeSuggestion([step2]);

        const result: GitOpsLastingFixTriggerResult =
          await GitOpsLastingFixTrigger.triggerForPutBack({
            suggestion,
            command: step2,
            watch: step2.revertWatch!,
          });

        expect(result).toEqual({
          kind: GitOpsLastingFixOutcomeKind.Deduped,
          taskId: TASK_ID.toString(),
          repositoryId: GITOPS_REPO_ID,
          sequence: 2,
        });
        expect(startTask).not.toHaveBeenCalled();
        expect(findGitOpsCandidates).not.toHaveBeenCalled();
      }
    });

    test("dedupes when the stored commandPlan already carries an Enqueued gitOpsLastingFix link", async () => {
      const alreadyLinked: AiRemediationCommand = makeCommand({
        sequence: 1,
        gitOpsLastingFix: {
          status: AiRemediationGitOpsLastingFixStatus.Enqueued,
          triggerReason:
            AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
          repositoryId: GITOPS_REPO_ID,
          repositoryFullName: "acme/k8s-gitops",
          taskId: TASK_ID.toString(),
          triggeredAt: "2026-12-07T10:00:00.000Z",
        },
      });
      const step2: AiRemediationCommand = makeCommand({
        sequence: 2,
        revertWatch: makeWatch(),
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([
        alreadyLinked,
        step2,
      ]);
      findSuggestion.mockResolvedValue(suggestion);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command: step2,
          watch: step2.revertWatch!,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Deduped,
        taskId: TASK_ID.toString(),
        repositoryId: GITOPS_REPO_ID,
        repositoryFullName: "acme/k8s-gitops",
        sequence: 1,
      });
      expect(startTask).not.toHaveBeenCalled();
    });

    test("dedupes repeated Proposed triggers without posting duplicate feed notes", async () => {
      findProject.mockResolvedValue({
        id: PROJECT_ID,
        enableAi: true,
        enableAutomaticIncidentRemediation: false,
      } as unknown as Project);

      const alreadyProposed: AiRemediationCommand = makeCommand({
        gitOpsLastingFix: {
          status: AiRemediationGitOpsLastingFixStatus.Proposed,
          triggerReason:
            AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
          repositoryId: GITOPS_REPO_ID,
          repositoryFullName: "acme/k8s-gitops",
          triggeredAt: "2026-12-07T10:00:00.000Z",
        },
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([
        alreadyProposed,
      ]);
      findSuggestion.mockResolvedValue(suggestion);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command: alreadyProposed,
          watch: makeWatch(),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Deduped);
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).not.toHaveBeenCalled();
      expect(postIncidentFeed).not.toHaveBeenCalled();
    });

    test("allows retrying when an earlier task ended in Error, Cancelled, or Stale", async () => {
      for (const failedStatus of [
        AIRunStatus.Error,
        AIRunStatus.Cancelled,
        AIRunStatus.Stale,
      ]) {
        startTask.mockClear();
        findRuns.mockResolvedValue([
          makeExistingTask({ status: failedStatus }),
        ]);

        const command: AiRemediationCommand = makeCommand({
          revertWatch: makeWatch(),
        });
        const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

        const result: GitOpsLastingFixTriggerResult =
          await GitOpsLastingFixTrigger.triggerForPutBack({
            suggestion,
            command,
            watch: command.revertWatch!,
          });

        expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
        expect(startTask).toHaveBeenCalledTimes(1);
      }
    });

    test("temporary mutation followed by putBackAt on the same suggestion enqueues at most 1 GitOps PR", async () => {
      const command: AiRemediationCommand = makeCommand();
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const first: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command,
        });
      expect(first.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);

      // Simulate the created task now present in DB when putBackAt fires later.
      findRuns.mockResolvedValue([
        makeExistingTask({ status: AIRunStatus.Running }),
      ]);

      const watch: AiRemediationRevertWatch = makeWatch();
      command.revertWatch = watch;

      const second: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(second.kind).toBe(GitOpsLastingFixOutcomeKind.Deduped);
      expect(startTask).toHaveBeenCalledTimes(1);
    });
  });

  describe("privacy redaction for private incidents and private alerts", () => {
    test("private incident: omits incident context from Code task, excludes private rationale/effect from prompt, and stamps redactedPrivateRecord", async () => {
      findIncident.mockResolvedValue({
        id: INCIDENT_ID,
        isPrivate: true,
      } as unknown as Incident);

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Enqueued,
        taskId: TASK_ID.toString(),
        repositoryId: GITOPS_REPO_ID,
        repositoryFullName: "acme/k8s-gitops",
        sequence: 1,
        redactedPrivateRecord: true,
      });

      // Incident context must NEVER be read or passed into the Code task for a private incident.
      expect(buildContext).not.toHaveBeenCalled();
      expect(startTask).toHaveBeenCalledTimes(1);

      const startArgs: Parameters<
        typeof CodeTaskRuns.startForDeclaredCodeChange
      >[0] = startTask.mock.calls[0]![0];
      expect(startArgs.context).toEqual([]);
      expect(startArgs.message).not.toContain(
        "SECRET_PRIVATE_INCIDENT_RATIONALE_DO_NOT_LEAK",
      );
      expect(startArgs.message).not.toContain(
        "SECRET_PRIVATE_EFFECT_DO_NOT_LEAK",
      );
      expect(startArgs.message).not.toContain(INCIDENT_ID.toString());
      expect(startArgs.message).toContain(
        "do not include private incident or alert details",
      );
      // Technical GitOps details are still included so the agent can write the PR.
      expect(startArgs.message).toContain("deployment/web");
      expect(startArgs.message).toContain("spec.replicas");

      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          lastingFix: expect.objectContaining({
            redactedPrivateRecord: true,
          }),
        }),
      );
    });

    test("private alert: omits alert context from Code task and redacts private details", async () => {
      findAlert.mockResolvedValue({
        id: ALERT_ID,
        isPrivate: true,
      } as unknown as Alert);

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command], {
        incidentId: undefined,
        alertId: ALERT_ID,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(result.redactedPrivateRecord).toBe(true);
      expect(buildContext).not.toHaveBeenCalled();
      expect(startTask.mock.calls[0]![0].context).toEqual([]);
    });

    test("fails CLOSED for privacy when incident privacy lookup fails or returns null", async () => {
      findIncident.mockRejectedValue(new Error("transient db read error"));

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(result.redactedPrivateRecord).toBe(true);
      expect(buildContext).not.toHaveBeenCalled();
      expect(startTask.mock.calls[0]![0].context).toEqual([]);
    });
  });

  describe("fail-closed behavior when no repository matches or gates refuse", () => {
    test("fails closed when no connected repositories exist", async () => {
      findGitOpsCandidates.mockResolvedValue([]);

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NoRepositories,
      });
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).not.toHaveBeenCalled();
      expect(postIncidentFeed).not.toHaveBeenCalled();
    });

    test("fails closed when the only connected repository has OnlyRepository (no GitOps code)", async () => {
      findGitOpsCandidates.mockResolvedValue([
        makeCandidate({
          name: "marketing-website",
          reason: DeclaredCodeOwnerReason.OnlyRepository,
          matchedPaths: [],
          score: 20,
        }),
      ]);

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NoMatchingRepository,
      });
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).not.toHaveBeenCalled();
    });

    test("fails closed when multiple connected repositories have NoEvidence", async () => {
      findGitOpsCandidates.mockResolvedValue([
        makeCandidate({
          id: GITOPS_REPO_ID,
          name: "api-service",
          reason: DeclaredCodeOwnerReason.NoEvidence,
          matchedPaths: [],
          score: 0,
        }),
        makeCandidate({
          id: OTHER_REPO_ID,
          name: "web-frontend",
          reason: DeclaredCodeOwnerReason.NoEvidence,
          matchedPaths: [],
          score: 0,
        }),
      ]);

      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NoMatchingRepository,
      });
      expect(startTask).not.toHaveBeenCalled();
    });

    test("fails closed when two GitOps repositories tie ambiguously on reason and score", async () => {
      findGitOpsCandidates.mockResolvedValue([
        makeCandidate({
          id: GITOPS_REPO_ID,
          name: "k8s-eu",
          reason: DeclaredCodeOwnerReason.HasCodeOfKind,
          matchedPaths: [],
          score: 45,
        }),
        makeCandidate({
          id: OTHER_REPO_ID,
          name: "k8s-us",
          reason: DeclaredCodeOwnerReason.HasCodeOfKind,
          matchedPaths: [],
          score: 45,
        }),
      ]);

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.AmbiguousRepository,
      });
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).not.toHaveBeenCalled();
    });

    test("fails closed for an unmarked putBackAt (no gitOps owner) when only weak HasCodeOfKind matches", async () => {
      findGitOpsCandidates.mockResolvedValue([
        makeCandidate({
          reason: DeclaredCodeOwnerReason.HasCodeOfKind,
          matchedPaths: [],
          score: 45,
        }),
      ]);

      const watch: AiRemediationRevertWatch = makeWatch();
      const command: AiRemediationCommand = makeCommand({
        gitOps: undefined,
        revertWatch: watch,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NoMatchingRepository,
      });
      expect(startTask).not.toHaveBeenCalled();
    });

    test("fails closed when project AI is disabled or Code product is switched off", async () => {
      findProject.mockResolvedValue({
        id: PROJECT_ID,
        enableAi: false,
      } as unknown as Project);

      const command: AiRemediationCommand = makeCommand({
        revertWatch: makeWatch(),
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      expect(
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch: command.revertWatch!,
        }),
      ).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.AiDisabled,
      });

      findProject.mockResolvedValue({
        id: PROJECT_ID,
        enableAi: true,
      } as unknown as Project);
      productOff.mockResolvedValue(ServerProductOffReason.SwitchedOff);

      expect(
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch: command.revertWatch!,
        }),
      ).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.CodeProductDisabled,
      });
      expect(startTask).not.toHaveBeenCalled();
    });

    test("honors rule code repository allowance and fails closed when allowance permits no repositories", async () => {
      findProject.mockResolvedValue({
        id: PROJECT_ID,
        enableAi: true,
        enableAutomaticIncidentRemediation: false,
      } as unknown as Project);
      jest
        .spyOn(RemediationCodeRepositories, "forRule")
        .mockResolvedValue(NO_CODE_REPOSITORY);

      const command: AiRemediationCommand = makeCommand();
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command], {
        autoRemediationRuleId: RULE_ID,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NoMatchingRepository,
      });
      expect(findGitOpsCandidates).not.toHaveBeenCalled();
    });

    test("scopes DeclaredCodeOwner resolution to repositories allowed by matching auto-remediation rules", async () => {
      getRules.mockResolvedValue({
        rulesSetUp: true,
        matchingRules: [
          {
            name: "Scoped GitOps rule",
            openCodeFixPullRequests: true,
            codeRepositories: [{ _id: GITOPS_REPO_ID }],
          },
        ],
      });

      const command: AiRemediationCommand = makeCommand();
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
        suggestion,
        command,
      });

      expect(findGitOpsCandidates).toHaveBeenCalledWith(
        expect.objectContaining({
          allowedRepositoryIds: new Set<string>([GITOPS_REPO_ID.toLowerCase()]),
        }),
      );
    });

    test("never throws when an underlying dependency fails", async () => {
      findRuns.mockRejectedValue(new Error("database unavailable"));

      const command: AiRemediationCommand = makeCommand({
        revertWatch: makeWatch(),
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command,
          watch: command.revertWatch!,
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.Error,
      });
    });

    test("pure helpers: resolveAllowedRepositoryIds and selectTriggerCommand", () => {
      expect(
        GitOpsLastingFixTrigger.resolveAllowedRepositoryIds(
          EVERY_CODE_REPOSITORY,
        ),
      ).toBeNull();
      expect(
        GitOpsLastingFixTrigger.resolveAllowedRepositoryIds(NO_CODE_REPOSITORY),
      ).toEqual(new Set<string>());
      expect(
        GitOpsLastingFixTrigger.resolveAllowedRepositoryIds({
          isEveryRepository: false,
          repositoryIds: ["ABC", "def"],
        }),
      ).toEqual(new Set<string>(["abc", "def"]));

      const nonEligible: AiRemediationCommand = makeCommand({
        sequence: 1,
        gitOps: HELM_GITOPS,
        revertWatch: undefined,
      });
      const argoTemp: AiRemediationCommand = makeCommand({
        sequence: 2,
        gitOps: ARGO_GITOPS,
        revertWatch: undefined,
      });
      const putBackStep: AiRemediationCommand = makeCommand({
        sequence: 3,
        gitOps: FLUX_KUSTOMIZATION_GITOPS,
        revertWatch: makeWatch(),
      });
      const plan: AiRemediationCommandPlan = {
        commands: [nonEligible, argoTemp, putBackStep],
      };

      expect(
        GitOpsLastingFixTrigger.selectTriggerCommand({
          plan,
          triggerReason:
            AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
        })?.sequence,
      ).toBe(2);
      expect(
        GitOpsLastingFixTrigger.selectTriggerCommand({
          plan,
          triggerReason:
            AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack,
        })?.sequence,
      ).toBe(3);
      expect(
        GitOpsLastingFixTrigger.selectTriggerCommand({
          plan,
          triggerReason:
            AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
          preferredSequence: 3,
        })?.sequence,
      ).toBe(3);
      expect(getCurrentPlan).toBeDefined();
    });
  });

  /*
   * WAITING FOR THE FIX'S VERIFICATION (#13500). A lasting pull request
   * keeps a fix's change, and nothing here can close one once it is open.
   * So OneUptime opens one on its own only once the fix's verification has
   * ended - verified, with nothing to verify against, or failed with its
   * rollback settled - and never for a fix that was rolled back. Before
   * then it is only proposed: a person opens it from the fix's card, which
   * offers none once the fix was rolled back (#13481), as the server
   * refuses one then (DeclaredCodeChanges.start).
   */
  describe("waits for the fix's verification before it opens a pull request (#13500)", () => {
    // What the trigger said on the incident's feed, the last time it posted.
    function lastFeedNote(): string {
      const calls: Array<Array<unknown>> = postIncidentFeed.mock.calls;

      return String(
        (calls[calls.length - 1]![0] as { feedInfoInMarkdown: string })
          .feedInfoInMarkdown,
      );
    }

    test.each([
      ["proposed, waiting for approval", undefined],
      [
        "running, or still watched by its verification",
        AutoRemediationVerificationStatus.Pending,
      ],
    ])(
      "a fix %s gets its lasting pull request proposed, never opened, with automatic fix pull requests on",
      async (
        _name: string,
        verificationStatus: AutoRemediationVerificationStatus | undefined,
      ) => {
        findSuggestion.mockResolvedValue(
          makeStoredSuggestion({ verificationStatus }),
        );

        const command: AiRemediationCommand = makeCommand({
          gitOps: ARGO_GITOPS,
        });
        const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

        const result: GitOpsLastingFixTriggerResult =
          await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
            suggestion,
            command,
          });

        expect(result).toEqual({
          kind: GitOpsLastingFixOutcomeKind.Proposed,
          proposalReason: LASTING_FIX_WAITS_FOR_VERIFICATION_REASON,
          repositoryId: GITOPS_REPO_ID,
          repositoryFullName: "acme/k8s-gitops",
          sequence: 1,
          redactedPrivateRecord: false,
        });
        expect(startTask).not.toHaveBeenCalled();
        expect(recordLastingFix).toHaveBeenCalledWith(
          expect.objectContaining({
            lastingFix: expect.objectContaining({
              status: AiRemediationGitOpsLastingFixStatus.Proposed,
            }),
          }),
        );
        expect(lastFeedNote()).toContain(
          "approve the lasting GitOps pull request",
        );
      },
    );

    test("a fix whose verification failed is opened only once its rollback settled with nothing undone", async () => {
      const watch: AiRemediationRevertWatch = makeWatch();

      // Failed, and its rollback has not settled yet: proposed.
      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
        }),
      );

      const waiting: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion: makeSuggestion([makeCommand({ revertWatch: watch })]),
          command: makeCommand({ revertWatch: watch }),
          watch,
        });

      expect(waiting.kind).toBe(GitOpsLastingFixOutcomeKind.Proposed);
      expect(waiting.proposalReason).toBe(
        LASTING_FIX_WAITS_FOR_VERIFICATION_REASON,
      );
      expect(startTask).not.toHaveBeenCalled();

      // Its rollback settled, and nothing was undone: its owner had put it back.
      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          plan: {
            commands: [makeCommand({ revertWatch: watch })],
            rollbackStatus: AiRemediationRollbackStatus.NotApplicable,
          },
        }),
      );

      const opened: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion: makeSuggestion([makeCommand({ revertWatch: watch })]),
          command: makeCommand({ revertWatch: watch }),
          watch,
        });

      expect(opened.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(startTask).toHaveBeenCalledTimes(1);
    });

    /*
     * The plan as stored decides, not the one the trigger was handed: the
     * verifier hands the plan it read before the rollback ran.
     */
    const undone: AiRemediationCommand = makeCommand({
      rollbackCommand: "kubectl scale deployment/web --replicas=2 -n shop",
      revertWatch: makeWatch(),
    });

    test.each([
      [
        "rolled back",
        {
          commands: [
            {
              ...undone,
              rollbackExecution: {
                status: AiRemediationCommandExecutionStatus.Succeeded,
              },
            },
          ],
          rollbackStatus: AiRemediationRollbackStatus.Completed,
        },
      ],
      [
        "whose rollback failed, its change left to be undone by hand",
        {
          commands: [
            {
              ...undone,
              rollbackExecution: {
                status: AiRemediationCommandExecutionStatus.Failed,
              },
            },
          ],
          rollbackStatus: AiRemediationRollbackStatus.Failed,
        },
      ],
      [
        "being rolled back",
        {
          commands: [undone],
          rollbackHeartbeatAt: "2026-12-07T10:05:00.000Z",
        },
      ],
    ])(
      "a fix %s gets nothing: no task, no proposal, no feed note",
      async (_name: string, stored: AiRemediationCommandPlan) => {
        findSuggestion.mockResolvedValue(
          makeStoredSuggestion({
            verificationStatus: AutoRemediationVerificationStatus.Failed,
            plan: stored,
          }),
        );

        const command: AiRemediationCommand = makeCommand({
          revertWatch: makeWatch(),
        });

        const result: GitOpsLastingFixTriggerResult =
          await GitOpsLastingFixTrigger.triggerForPutBack({
            suggestion: makeSuggestion([command]),
            command,
            watch: command.revertWatch!,
          });

        expect(result).toEqual({
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.RolledBack,
        });
        expect(findRuns).not.toHaveBeenCalled();
        expect(findGitOpsCandidates).not.toHaveBeenCalled();
        expect(startTask).not.toHaveBeenCalled();
        expect(recordLastingFix).not.toHaveBeenCalled();
        expect(postIncidentFeed).not.toHaveBeenCalled();
      },
    );

    test("a verification that cannot be read opens nothing: proposed only", async () => {
      findSuggestion.mockRejectedValue(
        new Error("Connection terminated unexpectedly"),
      );

      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion: makeSuggestion([command]),
          command,
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Proposed);
      expect(startTask).not.toHaveBeenCalled();
    });

    test("proposed while it waits, opened once its verification ended", async () => {
      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          verificationStatus: AutoRemediationVerificationStatus.Pending,
        }),
      );

      const command: AiRemediationCommand = makeCommand({
        gitOps: ARGO_GITOPS,
      });
      const suggestion: AutoRemediationSuggestion = makeSuggestion([command]);

      const proposed: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command,
        });

      expect(proposed.kind).toBe(GitOpsLastingFixOutcomeKind.Proposed);

      // Verified: its proposal is on the plan as stored, and it is opened now.
      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          plan: {
            commands: [
              makeCommand({
                gitOps: ARGO_GITOPS,
                gitOpsLastingFix: recordLastingFix.mock.calls[0]![0].lastingFix,
              }),
            ],
          },
        }),
      );

      const opened: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
          suggestion,
          command: makeCommand({ gitOps: ARGO_GITOPS }),
        });

      expect(opened.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(startTask).toHaveBeenCalledTimes(1);
      expect(recordLastingFix).toHaveBeenLastCalledWith(
        expect.objectContaining({
          lastingFix: expect.objectContaining({
            status: AiRemediationGitOpsLastingFixStatus.Enqueued,
            taskId: TASK_ID.toString(),
          }),
        }),
      );
    });

    test("hasVerificationEnded: verified, nothing to verify against, or failed with its rollback settled", () => {
      const ended: (
        verificationStatus: AutoRemediationVerificationStatus | undefined,
        plan: AiRemediationCommandPlan | null,
      ) => boolean = (
        verificationStatus: AutoRemediationVerificationStatus | undefined,
        plan: AiRemediationCommandPlan | null,
      ): boolean => {
        return GitOpsLastingFixTrigger.hasVerificationEnded({
          verificationStatus,
          plan,
        });
      };
      const plan: (
        rollbackStatus?: AiRemediationRollbackStatus,
      ) => AiRemediationCommandPlan = (
        rollbackStatus?: AiRemediationRollbackStatus,
      ): AiRemediationCommandPlan => {
        return {
          commands: [makeCommand()],
          ...(rollbackStatus ? { rollbackStatus } : {}),
        };
      };

      expect(ended(AutoRemediationVerificationStatus.Verified, plan())).toBe(
        true,
      );
      expect(ended(AutoRemediationVerificationStatus.Skipped, null)).toBe(true);
      expect(
        ended(
          AutoRemediationVerificationStatus.Failed,
          plan(AiRemediationRollbackStatus.NotApplicable),
        ),
      ).toBe(true);

      // A failed one whose rollback has not settled has not ended.
      expect(ended(AutoRemediationVerificationStatus.Failed, plan())).toBe(
        false,
      );
      expect(
        ended(
          AutoRemediationVerificationStatus.Failed,
          plan(AiRemediationRollbackStatus.NotAttempted),
        ),
      ).toBe(false);
      expect(ended(AutoRemediationVerificationStatus.Failed, null)).toBe(false);
      // Still watched, or never started: a proposal, or a read that failed.
      expect(ended(AutoRemediationVerificationStatus.Pending, plan())).toBe(
        false,
      );
      expect(ended(undefined, plan())).toBe(false);
    });
  });

  /*
   * What RemediationVerifier calls once a fix's verification has ended -
   * and, for one that failed it, once its rollback settled (#13500): the
   * step to make last is read from the plan as stored, where verification
   * recorded what it found put back.
   */
  describe("triggerAfterVerification", () => {
    test("the step verification found put back, as the plan as stored records it, gets its lasting pull request", async () => {
      // The plan the verifier read before its last look found it put back.
      const handed: AiRemediationCommand = makeCommand({
        revertWatch: makeWatch({
          putBackAt: undefined,
          putBackFields: undefined,
        }),
      });

      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          plan: {
            commands: [makeCommand({ revertWatch: makeWatch() })],
            rollbackStatus: AiRemediationRollbackStatus.NotApplicable,
          },
        }),
      );

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([handed]),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(startTask.mock.calls[0]![0].message).toContain(
        "reverted by controller",
      );
      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          lastingFix: expect.objectContaining({
            triggerReason:
              AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack,
          }),
        }),
      );
    });

    test("a change Argo CD or Flux reconciles back, verified and still standing, gets its lasting pull request", async () => {
      const command: AiRemediationCommand = makeCommand({
        gitOps: FLUX_KUSTOMIZATION_GITOPS,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([command]),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(startTask.mock.calls[0]![0].message).toContain(
        "ran `kubectl scale deployment/web --replicas=4 -n shop`",
      );
      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          lastingFix: expect.objectContaining({
            triggerReason:
              AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
          }),
        }),
      );
    });

    test("a change that never ran, or failed, has nothing to keep", async () => {
      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([
            makeCommand({ gitOps: ARGO_GITOPS, execution: undefined }),
            makeCommand({
              sequence: 2,
              gitOps: ARGO_GITOPS,
              revertWatch: makeWatch(),
              execution: {
                status: AiRemediationCommandExecutionStatus.Failed,
              },
            }),
          ]),
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NotEligible,
      });
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).not.toHaveBeenCalled();
    });

    test("a plan with no step a GitOps owner declares is not read again", async () => {
      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([
            makeCommand({ gitOps: undefined, revertWatch: undefined }),
          ]),
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NotEligible,
      });
      expect(findSuggestion).not.toHaveBeenCalled();
    });

    test("a fix that was rolled back gets nothing", async () => {
      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          plan: {
            commands: [
              makeCommand({
                revertWatch: makeWatch(),
                rollbackCommand:
                  "kubectl scale deployment/web --replicas=2 -n shop",
              }),
              makeCommand({
                sequence: 2,
                command: "kubectl rollout restart deployment/api -n shop",
                gitOps: undefined,
                rollbackCommand: "kubectl rollout undo deployment/api -n shop",
                rollbackExecution: {
                  status: AiRemediationCommandExecutionStatus.Succeeded,
                },
              }),
            ],
            rollbackStatus: AiRemediationRollbackStatus.Completed,
          },
        }),
      );

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([
            makeCommand({ revertWatch: makeWatch() }),
          ]),
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.RolledBack,
      });
      expect(startTask).not.toHaveBeenCalled();
      expect(recordLastingFix).not.toHaveBeenCalled();
      expect(postIncidentFeed).not.toHaveBeenCalled();
    });

    test("never throws", async () => {
      jest
        .spyOn(GitOpsLastingFixTrigger, "triggerForTemporaryMutation")
        .mockRejectedValue(new Error("trigger boom"));

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([makeCommand({ gitOps: ARGO_GITOPS })]),
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.Error,
      });
    });
  });

  /*
   * A lasting pull request proposed while a fix ran, for a fix that was then
   * rolled back (#13507): the fix's card no longer offers it and the server
   * refuses it (#13500), but the proposal's note stayed on the feed, asking
   * for it with one click. Once the rollback settled (triggerAfterVerification),
   * the proposal is marked withdrawn on the plan, once, and the feed says so
   * in a note of its own, which reaches the channels the proposal did.
   */
  describe("withdraws what it proposed for a fix that was rolled back (#13507)", () => {
    const PROPOSAL: AiRemediationGitOpsLastingFix = {
      status: AiRemediationGitOpsLastingFixStatus.Proposed,
      triggerReason:
        AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
      repositoryId: GITOPS_REPO_ID,
      repositoryFullName: "acme/k8s-gitops",
      matchedPaths: ["argocd/shop/deployment.yaml"],
      triggeredAt: "2026-12-07T10:00:00.000Z",
    };
    const WITHDRAWN_NOTE: string =
      "AI withdrew the lasting GitOps pull request it proposed in acme/k8s-gitops: Scale deployment/web in namespace shop to 4 replicas.";

    // The step the pull request was proposed for, which ran and was undone.
    function proposedStep(
      overrides: Partial<AiRemediationCommand> = {},
    ): AiRemediationCommand {
      return makeCommand({
        gitOps: ARGO_GITOPS,
        gitOpsLastingFix: PROPOSAL,
        rollbackCommand: "kubectl scale deployment/web --replicas=2 -n shop",
        rollbackExecution: {
          status: AiRemediationCommandExecutionStatus.Succeeded,
        },
        ...overrides,
      });
    }

    // The suggestion as stored once its verification failed.
    function storeFailed(plan: AiRemediationCommandPlan): void {
      findSuggestion.mockResolvedValue(
        makeStoredSuggestion({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          plan,
        }),
      );
    }

    // What the trigger said on the incident's feed, in order.
    function incidentNotes(): Array<string> {
      return postIncidentFeed.mock.calls.map(
        (
          call: Parameters<typeof IncidentFeedService.createIncidentFeedItem>,
        ) => {
          return String(call[0].feedInfoInMarkdown);
        },
      );
    }

    test.each([
      ["rolled back", AiRemediationRollbackStatus.Completed],
      [
        "whose rollback failed, its change left to be undone by hand",
        AiRemediationRollbackStatus.Failed,
      ],
    ])(
      "a fix %s: its proposal is marked withdrawn on the plan, and the feed says so",
      async (_name: string, rollbackStatus: AiRemediationRollbackStatus) => {
        storeFailed({ commands: [proposedStep()], rollbackStatus });

        const result: GitOpsLastingFixTriggerResult =
          await GitOpsLastingFixTrigger.triggerAfterVerification({
            suggestion: makeSuggestion([makeCommand({ gitOps: ARGO_GITOPS })]),
          });

        expect(result).toEqual({
          kind: GitOpsLastingFixOutcomeKind.Withdrawn,
          repositoryId: GITOPS_REPO_ID,
          repositoryFullName: "acme/k8s-gitops",
          sequence: 1,
        });
        expect(recordLastingFix).toHaveBeenCalledTimes(1);
        expect(recordLastingFix).toHaveBeenCalledWith({
          suggestionId: SUGGESTION_ID,
          sequence: 1,
          lastingFix: {
            ...PROPOSAL,
            status: AiRemediationGitOpsLastingFixStatus.Withdrawn,
          },
        });

        // One note, in the words the server refuses the pull request with.
        expect(incidentNotes()).toHaveLength(1);
        expect(incidentNotes()[0]).toContain(WITHDRAWN_NOTE);
        expect(incidentNotes()[0]).toContain(DECLARED_CODE_ROLLED_BACK_MESSAGE);
        expect(postIncidentFeed).toHaveBeenCalledWith(
          expect.objectContaining({
            incidentId: INCIDENT_ID,
            projectId: PROJECT_ID,
            workspaceNotification: expect.objectContaining({
              sendWorkspaceNotification: true,
            }),
          }),
        );

        // Nothing is asked of the code.
        expect(findRuns).not.toHaveBeenCalled();
        expect(findGitOpsCandidates).not.toHaveBeenCalled();
        expect(startTask).not.toHaveBeenCalled();
      },
    );

    test("a proposal for a step that never ran is withdrawn too, once another step's change was undone", async () => {
      storeFailed({
        commands: [
          proposedStep({ execution: undefined, rollbackExecution: undefined }),
          makeCommand({
            sequence: 2,
            command: "kubectl rollout restart deployment/api -n shop",
            gitOps: undefined,
            rollbackCommand: "kubectl rollout undo deployment/api -n shop",
            rollbackExecution: {
              status: AiRemediationCommandExecutionStatus.Succeeded,
            },
          }),
        ],
        rollbackStatus: AiRemediationRollbackStatus.Completed,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([
            makeCommand({ gitOps: ARGO_GITOPS, execution: undefined }),
          ]),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Withdrawn);
      expect(recordLastingFix).toHaveBeenCalledWith(
        expect.objectContaining({
          sequence: 1,
          lastingFix: expect.objectContaining({
            status: AiRemediationGitOpsLastingFixStatus.Withdrawn,
          }),
        }),
      );
      expect(incidentNotes()).toHaveLength(1);
      expect(incidentNotes()[0]).toContain(WITHDRAWN_NOTE);
    });

    test("a proposal withdrawn already is left as it is: the feed says it once", async () => {
      storeFailed({
        commands: [
          proposedStep({
            gitOpsLastingFix: {
              ...PROPOSAL,
              status: AiRemediationGitOpsLastingFixStatus.Withdrawn,
            },
          }),
        ],
        rollbackStatus: AiRemediationRollbackStatus.Completed,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([makeCommand({ gitOps: ARGO_GITOPS })]),
        });

      expect(result).toEqual({
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.RolledBack,
      });
      expect(recordLastingFix).not.toHaveBeenCalled();
      expect(postIncidentFeed).not.toHaveBeenCalled();
    });

    test("an alert's proposal is withdrawn on the alert's feed", async () => {
      storeFailed({
        commands: [proposedStep()],
        rollbackStatus: AiRemediationRollbackStatus.Completed,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([makeCommand({ gitOps: ARGO_GITOPS })], {
            incidentId: undefined,
            alertId: ALERT_ID,
          }),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Withdrawn);
      expect(postIncidentFeed).not.toHaveBeenCalled();
      expect(postAlertFeed).toHaveBeenCalledTimes(1);
      expect(postAlertFeed).toHaveBeenCalledWith(
        expect.objectContaining({
          alertId: ALERT_ID,
          projectId: PROJECT_ID,
          feedInfoInMarkdown: expect.stringContaining(WITHDRAWN_NOTE),
        }),
      );
    });

    /*
     * A proposal recorded while the fix was being rolled back - by a step
     * that ran meanwhile - is on the plan only once its trigger lets go of
     * the suggestion's lock: the plan is read again under it.
     */
    test("reads the plan again under the suggestion's lock, so a proposal recorded meanwhile is withdrawn too", async () => {
      const lock: SpyInstance<typeof Semaphore.lock> = jest.spyOn(
        Semaphore,
        "lock",
      );

      findSuggestion
        .mockResolvedValueOnce(
          makeStoredSuggestion({
            verificationStatus: AutoRemediationVerificationStatus.Failed,
            plan: {
              commands: [proposedStep({ gitOpsLastingFix: undefined })],
              rollbackStatus: AiRemediationRollbackStatus.Completed,
            },
          }),
        )
        .mockResolvedValueOnce(
          makeStoredSuggestion({
            verificationStatus: AutoRemediationVerificationStatus.Failed,
            plan: {
              commands: [proposedStep()],
              rollbackStatus: AiRemediationRollbackStatus.Completed,
            },
          }),
        );

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([makeCommand({ gitOps: ARGO_GITOPS })]),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Withdrawn);
      expect(findSuggestion).toHaveBeenCalledTimes(2);
      expect(lock).toHaveBeenCalledWith(
        expect.objectContaining({ key: SUGGESTION_ID.toString() }),
      );
      expect(lock.mock.invocationCallOrder[0]!).toBeLessThan(
        findSuggestion.mock.invocationCallOrder[1]!,
      );
      expect(incidentNotes()).toHaveLength(1);
    });

    /*
     * A fix nothing of which was undone (its owner had put it back, or no
     * step had an undo) was not rolled back: its proposal stands, and now
     * that its verification has ended it is opened.
     */
    test("a fix nothing of which was undone keeps its proposal: it is opened, never withdrawn", async () => {
      storeFailed({
        commands: [proposedStep({ rollbackExecution: undefined })],
        rollbackStatus: AiRemediationRollbackStatus.NotApplicable,
      });

      const result: GitOpsLastingFixTriggerResult =
        await GitOpsLastingFixTrigger.triggerAfterVerification({
          suggestion: makeSuggestion([makeCommand({ gitOps: ARGO_GITOPS })]),
        });

      expect(result.kind).toBe(GitOpsLastingFixOutcomeKind.Enqueued);
      expect(startTask).toHaveBeenCalledTimes(1);
      expect(recordLastingFix).not.toHaveBeenCalledWith(
        expect.objectContaining({
          lastingFix: expect.objectContaining({
            status: AiRemediationGitOpsLastingFixStatus.Withdrawn,
          }),
        }),
      );
      expect(incidentNotes().join("\n")).not.toContain("withdrew");
    });
  });
});
