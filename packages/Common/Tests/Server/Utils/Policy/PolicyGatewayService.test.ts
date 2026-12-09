/*
 * Import AIToolbox before CodeWriteTools so the toolbox circular import settles
 * in the same order as production (see CodeWriteTools.test.ts).
 */
import AIToolbox from "../../../../Server/Utils/AI/Toolbox/Index";
import {
  CommitCodeToBranchTool,
  OpenCodePullRequestTool,
} from "../../../../Server/Utils/AI/Toolbox/CodeWriteTools";
import { ToolContext } from "../../../../Server/Utils/AI/Toolbox/ToolTypes";
import CodeFixRunRepository from "../../../../Server/Utils/AI/CodeFix/CodeFixRunRepository";
import CodeFixStartGate, {
  CodeFixStart,
} from "../../../../Server/Utils/AI/CodeFix/CodeFixStartGate";
import CodeTaskGate from "../../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import McpRemediationRunner from "../../../../Server/Utils/AI/Remediation/McpRemediationRunner";
import { McpChangeDecision } from "../../../../Server/Utils/AI/Mcp/McpRunToolkit";
import ExternalMcpServerConnection from "../../../../Server/Utils/AI/Mcp/ExternalMcpServerConnection";
import PolicyGatewayService, {
  PolicyAuditChainVerification,
} from "../../../../Server/Utils/Policy/PolicyGatewayService";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import AIAgentTaskPullRequestService from "../../../../Server/Services/AIAgentTaskPullRequestService";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import AutoRemediationRuleEngineService from "../../../../Server/Services/AutoRemediationRuleEngineService";
import AutoRemediationRuleService from "../../../../Server/Services/AutoRemediationRuleService";
import AutoRemediationSuggestionService from "../../../../Server/Services/AutoRemediationSuggestionService";
import CodeRepositoryService from "../../../../Server/Services/CodeRepositoryService";
import ExternalMcpServerService from "../../../../Server/Services/ExternalMcpServerService";
import IncidentFeedService from "../../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import KubernetesClusterAiAccessService from "../../../../Server/Services/KubernetesClusterAiAccessService";
import ProjectService from "../../../../Server/Services/ProjectService";
import RunbookRuleEngineService from "../../../../Server/Services/RunbookRuleEngineService";
import RunnerJobService from "../../../../Server/Services/RunnerJobService";
import ScheduledMaintenanceService from "../../../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../../../Server/Services/ScheduledMaintenanceStateService";
import AIInvestigationQueue from "../../../../Server/Utils/AI/SRE/InvestigationQueue";
import GitHubUtil from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import logger from "../../../../Server/Utils/Logger";
import AutoRemediationRule from "../../../../Models/DatabaseModels/AutoRemediationRule";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import ExternalMcpServer from "../../../../Models/DatabaseModels/ExternalMcpServer";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import Project from "../../../../Models/DatabaseModels/Project";
import ScheduledMaintenance from "../../../../Models/DatabaseModels/ScheduledMaintenance";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import { CodeTaskBlockerType } from "../../../../Types/AI/CodeTask";
import ExternalMcpServerAuthType from "../../../../Types/AI/ExternalMcpServer/ExternalMcpServerAuthType";
import AutoRemediationAction from "../../../../Types/AutoRemediation/AutoRemediationAction";
import AutoRemediationExecutionMode from "../../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "../../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import {
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
  ExternalMcpToolCallStatus,
} from "../../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import { PlanType } from "../../../../Types/Billing/SubscriptionPlan";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import {
  KubernetesAiRemediationMode,
  KubernetesClusterAiAccessStatus,
} from "../../../../Types/Kubernetes/KubernetesClusterAiAccess";
import ObjectID from "../../../../Types/ObjectID";
import {
  GENESIS_POLICY_DIGEST,
  PolicyActionCategory,
  PolicyAuditRecord,
  PolicyChangeFreezeWindow,
  PolicyDecisionEffect,
  PolicyDecisionReason,
  PolicyDecisionReasonCode,
  PolicyEvaluationRequest,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
  PolicyRule,
} from "../../../../Types/Policy/PolicyGateway";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { stubProjectDirectory } from "../../TestingUtils/ProjectDirectory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const REPO_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const USER_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");
const SUGGESTION_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const SERVER_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);
const RULE_ID: ObjectID = new ObjectID("99999999-9999-4999-8999-999999999999");
const RUNBOOK_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const CLUSTER_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const FIXED_TIME: string = "2026-12-07T15:00:00.000Z";

function buildRepo(): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo._id = REPO_ID.toString();
  repo.id = REPO_ID;
  repo.name = "checkout";
  repo.organizationName = "acme";
  repo.repositoryName = "checkout";
  repo.mainBranchName = "main";
  repo.repositoryHostedAt = CodeRepositoryType.GitHub;
  repo.gitHubAppInstallationId = "12345";
  return repo;
}

beforeEach(() => {
  PolicyGatewayService.resetForTests();
  jest.spyOn(logger, "info").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  PolicyGatewayService.resetForTests();
  jest.restoreAllMocks();
});

describe("PolicyGatewayService — tamper-evident SHA-256 decision digest & hash chain", () => {
  test("computes identical deterministic SHA-256 digests regardless of key insertion order", () => {
    const payloadA: Omit<PolicyAuditRecord, "digest"> = {
      recordId: "rec-1",
      sequence: 1,
      projectId: PROJECT_ID.toString(),
      evaluatedAt: FIXED_TIME,
      plane: PolicyExecutionPlane.CodeWrite,
      action: "commit_code_to_branch",
      riskTier: PolicyRiskTier.StandardWrite,
      effectiveRiskTier: PolicyRiskTier.StandardWrite,
      effect: PolicyDecisionEffect.Allow,
      allowed: true,
      requiredApprovals: 0,
      matchedRuleIds: ["r-1"],
      reasonCodes: [PolicyDecisionReasonCode.AllowedByDefault],
      summary: "Allowed by policy gateway.",
      failClosed: false,
      targetSummary: { repository: "acme/checkout", branchName: "feature/fix" },
      previousDigest: GENESIS_POLICY_DIGEST,
    };

    const payloadB: Omit<PolicyAuditRecord, "digest"> = {
      previousDigest: GENESIS_POLICY_DIGEST,
      targetSummary: { branchName: "feature/fix", repository: "acme/checkout" },
      failClosed: false,
      summary: "Allowed by policy gateway.",
      reasonCodes: [PolicyDecisionReasonCode.AllowedByDefault],
      matchedRuleIds: ["r-1"],
      requiredApprovals: 0,
      allowed: true,
      effect: PolicyDecisionEffect.Allow,
      effectiveRiskTier: PolicyRiskTier.StandardWrite,
      riskTier: PolicyRiskTier.StandardWrite,
      action: "commit_code_to_branch",
      plane: PolicyExecutionPlane.CodeWrite,
      evaluatedAt: FIXED_TIME,
      projectId: PROJECT_ID.toString(),
      sequence: 1,
      recordId: "rec-1",
    };

    const digestA: string =
      PolicyGatewayService.computeDecisionDigest(payloadA);
    const digestB: string =
      PolicyGatewayService.computeDecisionDigest(payloadB);

    expect(digestA).toMatch(/^[0-9a-f]{64}$/);
    expect(digestA).toBe(digestB);
  });

  test("chains decisions per project, isolates tenants, and detects tampering", async () => {
    const sinkRecords: Array<PolicyAuditRecord> = [];
    PolicyGatewayService.registerAuditSink((record: PolicyAuditRecord) => {
      sinkRecords.push(record);
    });

    const first: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "commit_code_to_branch",
        riskTier: PolicyRiskTier.StandardWrite,
        evaluatedAt: FIXED_TIME,
        target: { repository: "acme/api", branchName: "feature/a" },
      });

    const second: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "commit_code_to_branch",
        riskTier: PolicyRiskTier.StandardWrite,
        evaluatedAt: FIXED_TIME,
        target: { repository: "acme/api", branchName: "main" },
      });

    const otherTenant: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: OTHER_PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.Workflow,
        action: "run_workflow",
        riskTier: PolicyRiskTier.LowRiskWrite,
        evaluatedAt: FIXED_TIME,
      });

    expect(first.auditRecord.sequence).toBe(1);
    expect(first.auditRecord.previousDigest).toBe(GENESIS_POLICY_DIGEST);
    expect(second.auditRecord.sequence).toBe(2);
    expect(second.auditRecord.previousDigest).toBe(first.auditRecord.digest);
    expect(otherTenant.auditRecord.sequence).toBe(1);
    expect(otherTenant.auditRecord.previousDigest).toBe(GENESIS_POLICY_DIGEST);
    expect(sinkRecords).toHaveLength(3);

    const projectChain: Array<PolicyAuditRecord> =
      PolicyGatewayService.getRecentAuditRecords(PROJECT_ID);
    expect(projectChain).toHaveLength(2);

    const verified: PolicyAuditChainVerification =
      PolicyGatewayService.verifyAuditChain(projectChain);
    expect(verified).toEqual({ valid: true, verifiedCount: 2 });

    // Tampering with the second record's effect breaks digest verification.
    const tampered: Array<PolicyAuditRecord> = [
      projectChain[0]!,
      {
        ...projectChain[1]!,
        effect: PolicyDecisionEffect.Allow,
        allowed: true,
      },
    ];
    const tamperedCheck: PolicyAuditChainVerification =
      PolicyGatewayService.verifyAuditChain(tampered);
    expect(tamperedCheck.valid).toBe(false);
    expect(tamperedCheck.brokenAtIndex).toBe(1);
  });

  test("continues and preserves policy verdict even when an audit sink throws", async () => {
    PolicyGatewayService.registerAuditSink(() => {
      throw new Error("audit sink offline");
    });

    const result: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "commit_code_to_branch",
        riskTier: PolicyRiskTier.StandardWrite,
        evaluatedAt: FIXED_TIME,
        target: { branchName: "main" },
      });

    expect(result.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(result.decision.allowed).toBe(false);
  });
});

describe("PolicyGatewayService — fail-closed error handling & live database context", () => {
  test("fails closed when a context loader, rules provider, or error-budget provider throws", async () => {
    PolicyGatewayService.registerContextLoader(async () => {
      throw new Error("policy store timeout");
    });

    const fromLoader: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.Runbook,
        action: "execute_runbook",
        riskTier: PolicyRiskTier.LowRiskWrite,
        evaluatedAt: FIXED_TIME,
      });

    expect(fromLoader.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(fromLoader.decision.allowed).toBe(false);
    expect(fromLoader.decision.failClosed).toBe(true);
    expect(fromLoader.decision.reasons[0]?.code).toBe(
      PolicyDecisionReasonCode.PolicyContextUnavailable,
    );
    expect(fromLoader.auditRecord.failClosed).toBe(true);

    PolicyGatewayService.resetForTests();
    PolicyGatewayService.registerRulesProvider(async () => {
      throw new Error("rules reader failed");
    });

    const fromRules: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.Workflow,
        action: "execute_workflow",
        riskTier: PolicyRiskTier.LowRiskWrite,
        evaluatedAt: FIXED_TIME,
      });

    expect(fromRules.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(fromRules.decision.failClosed).toBe(true);

    PolicyGatewayService.resetForTests();
    PolicyGatewayService.registerErrorBudgetFreezeProvider(async () => {
      throw new Error("slo store unavailable");
    });

    const fromSlo: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.ProgressiveDelivery,
        action: "promote_canary",
        riskTier: PolicyRiskTier.LowRiskWrite,
        evaluatedAt: FIXED_TIME,
      });

    expect(fromSlo.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(fromSlo.decision.failClosed).toBe(true);
  });

  test("loads active ScheduledMaintenance, active critical Incidents, Project two-approvals, and P4.6 error-budget hook when Postgres is connected", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.requireTwoApprovalsForRiskierFixes = true;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    const ongoingMaintenance: ScheduledMaintenance = new ScheduledMaintenance();
    ongoingMaintenance.id = ObjectID.generate();
    ongoingMaintenance.title = "Database Upgrade Window";
    ongoingMaintenance.startsAt = new Date("2026-12-07T14:00:00.000Z");
    ongoingMaintenance.endsAt = new Date("2026-12-07T16:00:00.000Z");
    jest
      .spyOn(ScheduledMaintenanceService, "findBy")
      .mockResolvedValue([ongoingMaintenance]);
    jest
      .spyOn(
        ScheduledMaintenanceStateService,
        "getOverScheduledMaintenanceStateIds",
      )
      .mockResolvedValue([ObjectID.generate()]);

    const openStateId: ObjectID = ObjectID.generate();
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([openStateId]);

    const criticalSeverity: IncidentSeverity = new IncidentSeverity();
    criticalSeverity.name = "Critical Incident";
    criticalSeverity.slug = "critical";
    criticalSeverity.order = 1;
    const criticalIncident: Incident = new Incident();
    criticalIncident.id = INCIDENT_ID;
    criticalIncident.title = "Payments DB Down";
    criticalIncident.incidentSeverity = criticalSeverity;
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([criticalIncident]);

    // Non-reliability feature change is blocked by both maintenance freeze & critical incident freeze.
    const featureChange: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: FIXED_TIME,
        target: {
          repository: "acme/checkout",
          branchName: "oneuptime-ai/feat",
        },
      });

    expect(featureChange.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(
      featureChange.decision.reasons.map(
        (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
          return r.code;
        },
      ),
    ).toEqual(
      expect.arrayContaining([
        PolicyDecisionReasonCode.ChangeFreezeActive,
        PolicyDecisionReasonCode.ActiveIncidentFreeze,
      ]),
    );

    // High-risk reliability fix is exempted from both freezes, but escalated to 2-person approval by Project setting.
    const highRiskFix: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.InfraAgent,
        action: "scale_down_canary",
        riskTier: PolicyRiskTier.HighRiskWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        evaluatedAt: FIXED_TIME,
      });

    expect(highRiskFix.decision.effect).toBe(
      PolicyDecisionEffect.RequireTwoPersonApproval,
    );
    expect(highRiskFix.decision.requiredApprovals).toBe(2);
    expect(highRiskFix.decision.allowed).toBe(false);

    // Live DB read failure fails closed.
    jest
      .spyOn(ScheduledMaintenanceService, "findBy")
      .mockRejectedValue(new Error("connection reset") as never);

    const dbFailure: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.Runbook,
        action: "execute_runbook",
        riskTier: PolicyRiskTier.LowRiskWrite,
        evaluatedAt: FIXED_TIME,
      });

    expect(dbFailure.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(dbFailure.decision.failClosed).toBe(true);
  });

  test("an event that is over freezes nothing, though its window is still open", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.requireTwoApprovalsForRiskierFixes = false;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    // In a state of the project's own after Ended, such as "Reviewing".
    const reviewingStateId: ObjectID = ObjectID.generate();
    const reviewedMaintenance: ScheduledMaintenance =
      new ScheduledMaintenance();
    reviewedMaintenance.id = ObjectID.generate();
    reviewedMaintenance.title = "Database Upgrade Window";
    reviewedMaintenance.startsAt = new Date("2026-12-07T14:00:00.000Z");
    reviewedMaintenance.endsAt = new Date("2026-12-07T16:00:00.000Z");
    reviewedMaintenance.currentScheduledMaintenanceStateId = reviewingStateId;
    jest
      .spyOn(ScheduledMaintenanceService, "findBy")
      .mockResolvedValue([reviewedMaintenance]);
    jest
      .spyOn(
        ScheduledMaintenanceStateService,
        "getOverScheduledMaintenanceStateIds",
      )
      .mockResolvedValue([reviewingStateId]);
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([]);

    const featureChange: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: FIXED_TIME,
        target: {
          repository: "acme/checkout",
          branchName: "oneuptime-ai/feat",
        },
      });

    expect(featureChange.decision.failClosed).toBe(false);
    expect(
      featureChange.decision.reasons.map(
        (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
          return r.code;
        },
      ),
    ).not.toContain(PolicyDecisionReasonCode.ChangeFreezeActive);
  });

  test("invokes registered P4.6 SLO error-budget freeze provider hook", async () => {
    PolicyGatewayService.registerErrorBudgetFreezeProvider(async () => {
      return {
        isFrozen: true,
        sloId: "slo-checkout",
        sloName: "Checkout 99.95%",
        reason: "Checkout SLO error budget is 0% remaining.",
      };
    });

    await expect(
      PolicyGatewayService.assertAllowed({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.ProgressiveDelivery,
        action: "deploy_release",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.Deployment,
        evaluatedAt: FIXED_TIME,
      }),
    ).rejects.toThrow(/Checkout SLO error budget is 0% remaining/);
  });
});

describe("Integration — CodeWriteTools wired to PolicyGatewayService", () => {
  const ctx: ToolContext = {
    projectId: PROJECT_ID,
    props: { isRoot: true, userId: USER_ID },
  };

  function setupCodeWriteMocks(): {
    commitSpy: SpyInstance<typeof GitHubUtil.commitFilesToBranch>;
    createBranchSpy: SpyInstance<typeof GitHubUtil.createBranch>;
    prSpy: SpyInstance<typeof GitHubUtil.createPullRequestWithToken>;
  } {
    // Reference AIToolbox so lint keeps the deliberate ordering import above.
    expect(AIToolbox).toBeDefined();

    jest
      .spyOn(CodeRepositoryService, "findBy")
      .mockResolvedValue([buildRepo()] as never);
    jest
      .spyOn(CodeRepositoryService, "findOneUpdatableById")
      .mockResolvedValue(buildRepo() as never);
    jest
      .spyOn(GitHubInstallationBinding, "getBoundInstallationId")
      .mockResolvedValue("12345");
    jest.spyOn(GitHubUtil, "getDefaultBranchName").mockResolvedValue("main");
    jest.spyOn(GitHubUtil, "getBranch").mockResolvedValue({
      name: "feature/fix",
      headSha: "abc123",
      isProtected: false,
    });
    const commitSpy: SpyInstance<typeof GitHubUtil.commitFilesToBranch> = jest
      .spyOn(GitHubUtil, "commitFilesToBranch")
      .mockResolvedValue({
        commitSha: "deadbeef1234567",
        branchName: "feature/fix",
        htmlUrl: "https://github.com/acme/checkout/commit/deadbeef",
      });
    const createBranchSpy: SpyInstance<typeof GitHubUtil.createBranch> = jest
      .spyOn(GitHubUtil, "createBranch")
      .mockResolvedValue(true);
    const prSpy: SpyInstance<typeof GitHubUtil.createPullRequestWithToken> =
      jest.spyOn(GitHubUtil, "createPullRequestWithToken").mockResolvedValue({
        pullRequestId: 9,
        pullRequestNumber: 9,
        state: PullRequestState.Open,
      } as never);
    jest
      .spyOn(AIAgentTaskPullRequestService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(AIAgentTaskPullRequestService, "create")
      .mockResolvedValue({} as never);

    return { commitSpy, createBranchSpy, prSpy };
  }

  test("blocks commit_code_to_branch on sensitive paths (.github/workflows/*) and release/* branches before writing", async () => {
    const { commitSpy } = setupCodeWriteMocks();

    await expect(
      CommitCodeToBranchTool.execute(
        {
          branchName: "feature/fix",
          commitMessage: "edit workflow",
          changes: [
            { filePath: ".github/workflows/deploy.yml", content: "name: ci\n" },
          ],
        },
        ctx,
      ),
    ).rejects.toBeInstanceOf(NotAuthorizedException);

    expect(commitSpy).not.toHaveBeenCalled();

    jest.spyOn(GitHubUtil, "getBranch").mockResolvedValue({
      name: "release/v2.0",
      headSha: "abc123",
      isProtected: false,
    });

    await expect(
      CommitCodeToBranchTool.execute(
        {
          branchName: "release/v2.0",
          commitMessage: "hotfix",
          changes: [
            { filePath: "src/app.ts", content: "export const x = 1;\n" },
          ],
        },
        ctx,
      ),
    ).rejects.toThrow(/protected branch/i);

    expect(commitSpy).not.toHaveBeenCalled();
  });

  test("blocks open_code_pull_request during active change freeze and allows normal PR with audit record", async () => {
    const { createBranchSpy, prSpy } = setupCodeWriteMocks();

    const nowWindow: PolicyChangeFreezeWindow = {
      id: "freeze-1",
      name: "Holiday Freeze",
      startsAt: new Date(Date.now() - 3600_000).toISOString(),
      endsAt: new Date(Date.now() + 3600_000).toISOString(),
    };
    PolicyGatewayService.setProjectFreezeWindows(PROJECT_ID, [nowWindow]);

    await expect(
      OpenCodePullRequestTool.execute(
        {
          title: "Refactor checkout",
          description: "Cleanup",
          changes: [
            {
              filePath: "src/billing/charge.ts",
              content: "export const x = 1;\n",
            },
          ],
        },
        ctx,
      ),
    ).rejects.toThrow(/Holiday Freeze/);

    expect(createBranchSpy).not.toHaveBeenCalled();
    expect(prSpy).not.toHaveBeenCalled();

    PolicyGatewayService.clearProjectFreezeWindows(PROJECT_ID);

    await OpenCodePullRequestTool.execute(
      {
        title: "Refactor checkout",
        description: "Cleanup",
        changes: [
          {
            filePath: "src/billing/charge.ts",
            content: "export const x = 1;\n",
          },
        ],
      },
      ctx,
    );

    expect(prSpy).toHaveBeenCalledTimes(1);
    const records: Array<PolicyAuditRecord> =
      PolicyGatewayService.getRecentAuditRecords(PROJECT_ID);
    expect(records).toHaveLength(2);
    expect(records[0]!.allowed).toBe(false);
    expect(records[1]!.allowed).toBe(true);
    expect(PolicyGatewayService.verifyAuditChain(records).valid).toBe(true);
  });

  test("fails closed in CommitCodeToBranchTool when policy context loader throws", async () => {
    const { commitSpy } = setupCodeWriteMocks();
    PolicyGatewayService.registerContextLoader(async () => {
      throw new Error("policy DB unavailable");
    });

    await expect(
      CommitCodeToBranchTool.execute(
        {
          branchName: "feature/fix",
          commitMessage: "fix",
          changes: [
            { filePath: "src/app.ts", content: "export const x = 1;\n" },
          ],
        },
        ctx,
      ),
    ).rejects.toThrow(/failed closed/i);

    expect(commitSpy).not.toHaveBeenCalled();
  });
});

describe("Integration — McpRemediationRunner wired to PolicyGatewayService", () => {
  test("blocks denied MCP tool calls and downgrades MakeChanges to Propose on protected namespaces", async () => {
    jest
      .spyOn(AutoRemediationSuggestionService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const denyRule: PolicyRule = {
      id: "deny-drop-db-mcp",
      effect: PolicyDecisionEffect.Deny,
      reason: "Destructive MCP database tool is denied.",
      scope: {
        planes: [PolicyExecutionPlane.ExternalMcp],
        mcpToolNames: ["drop_*"],
      },
    };
    PolicyGatewayService.setProjectRules(PROJECT_ID, [denyRule]);

    const plan: ExternalMcpToolCallPlan = ExternalMcpToolCallPlanUtil.empty();
    const deniedDecision: McpChangeDecision =
      await McpRemediationRunner.decideChange({
        projectId: PROJECT_ID,
        suggestionId: SUGGESTION_ID,
        plan,
        mode: "MakeChanges",
        request: {
          serverId: SERVER_ID.toString(),
          serverName: "AWS",
          toolName: "drop_database",
          arguments: { db: "prod" },
        },
      });

    expect(deniedDecision.run).toBe(false);
    expect(deniedDecision.textForLlm).toContain("blocked by policy gateway");
    expect(plan.calls).toHaveLength(0);

    // Calling a tool targeting kube-system in MakeChanges mode downgrades to Proposed.
    const downgraded: McpChangeDecision =
      await McpRemediationRunner.decideChange({
        projectId: PROJECT_ID,
        suggestionId: SUGGESTION_ID,
        plan,
        mode: "MakeChanges",
        request: {
          serverId: SERVER_ID.toString(),
          serverName: "K8s",
          toolName: "restart_deployment",
          arguments: { namespace: "kube-system", deployment: "coredns" },
        },
      });

    expect(downgraded.run).toBe(false);
    expect(downgraded.textForLlm).toContain(
      "policy gateway requires human approval",
    );
    expect(plan.calls).toHaveLength(1);
    expect(plan.calls[0]!.status).toBe(ExternalMcpToolCallStatus.Proposed);
  });

  test("executeApprovedCalls blocks MCP execution if a deny policy is active at execution time", async () => {
    const server: ExternalMcpServer = new ExternalMcpServer();
    server.id = SERVER_ID;
    server._id = SERVER_ID.toString();
    server.projectId = PROJECT_ID;
    server.name = "AWS";
    server.url = "http://127.0.0.1:1/mcp";
    server.authType = ExternalMcpServerAuthType.BearerToken;
    server.bearerToken = ["dummy", "token"].join("_");
    server.isEnabled = true;

    let storedPlan: ExternalMcpToolCallPlan = {
      calls: [
        {
          sequence: 1,
          serverId: SERVER_ID.toString(),
          serverNameSnapshot: "AWS",
          toolName: "restart_service",
          arguments: { service: "api" },
          status: ExternalMcpToolCallStatus.Proposed,
        },
        {
          sequence: 2,
          serverId: SERVER_ID.toString(),
          serverNameSnapshot: "AWS",
          toolName: "restart_service",
          arguments: { service: "worker" },
          status: ExternalMcpToolCallStatus.Proposed,
        },
      ],
    };

    jest.spyOn(Semaphore, "lock").mockResolvedValue({
      id: "lock",
    } as unknown as SemaphoreMutex);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue({ enableAi: true } as unknown as Project);
    jest
      .spyOn(AutoRemediationSuggestionService, "findOneById")
      .mockImplementation((async () => {
        const suggestion: AutoRemediationSuggestion =
          new AutoRemediationSuggestion();
        suggestion.id = SUGGESTION_ID;
        suggestion.projectId = PROJECT_ID;
        suggestion.status = AutoRemediationSuggestionStatus.Approved;
        suggestion.suggestionType = AutoRemediationSuggestionType.McpToolCalls;
        suggestion.verificationStatus =
          AutoRemediationVerificationStatus.Pending;
        suggestion.mcpToolCallPlan =
          ExternalMcpToolCallPlanUtil.toJSON(storedPlan);
        suggestion.incidentId = INCIDENT_ID;
        return suggestion;
      }) as never);
    jest
      .spyOn(AutoRemediationSuggestionService, "updateOneById")
      .mockImplementation((async (args: { data: Record<string, unknown> }) => {
        if (args.data["mcpToolCallPlan"]) {
          storedPlan = ExternalMcpToolCallPlanUtil.parse(
            args.data["mcpToolCallPlan"],
          )!;
        }
      }) as never);
    jest
      .spyOn(ExternalMcpServerService, "findServersForRun")
      .mockResolvedValue([server]);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);

    const fromServerSpy: SpyInstance<
      typeof ExternalMcpServerConnection.fromServer
    > = jest.spyOn(ExternalMcpServerConnection, "fromServer");

    PolicyGatewayService.setProjectRules(PROJECT_ID, [
      {
        id: "emergency-mcp-lockdown",
        effect: PolicyDecisionEffect.Deny,
        reason: "External MCP mutations are locked down by security.",
        scope: { planes: [PolicyExecutionPlane.ExternalMcp] },
      },
    ]);

    await McpRemediationRunner.executeApprovedCalls({
      suggestionId: SUGGESTION_ID,
    });

    expect(fromServerSpy).not.toHaveBeenCalled();
    expect(storedPlan.calls[0]!.status).toBe(ExternalMcpToolCallStatus.Failed);
    expect(storedPlan.calls[0]!.errorMessage).toContain("locked down");
    expect(storedPlan.calls[1]!.status).toBe(ExternalMcpToolCallStatus.Skipped);
  });
});

describe("Integration — AutoRemediationRuleEngineService wired to PolicyGatewayService", () => {
  function setupRuleEngineBaseline(): {
    startRunbookSpy: SpyInstance<
      typeof RunbookRuleEngineService.startRunbookFor
    >;
    createdSuggestions: Array<AutoRemediationSuggestion>;
    enqueueSpy: SpyInstance<typeof AIInvestigationQueue.enqueue>;
  } {
    stubProjectDirectory({});
    const createdSuggestions: Array<AutoRemediationSuggestion> = [];

    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      enableAi: true,
      enableAutomaticIncidentRemediation: true,
      enableAutomaticAlertRemediation: true,
    } as unknown as Project);
    jest
      .spyOn(AutoRemediationSuggestionService, "findBy")
      .mockResolvedValue([]);
    jest
      .spyOn(AutoRemediationSuggestionService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(AutoRemediationSuggestionService, "create")
      .mockImplementation(async (args: unknown) => {
        const suggestion: AutoRemediationSuggestion = (
          args as { data: AutoRemediationSuggestion }
        ).data;
        suggestion.id = SUGGESTION_ID;
        createdSuggestions.push(suggestion);
        return suggestion;
      });
    jest
      .spyOn(AutoRemediationSuggestionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined as never);
    jest.spyOn(RunnerJobService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([]);

    const startRunbookSpy: SpyInstance<
      typeof RunbookRuleEngineService.startRunbookFor
    > = jest
      .spyOn(RunbookRuleEngineService, "startRunbookFor")
      .mockResolvedValue(null);
    const enqueueSpy: SpyInstance<typeof AIInvestigationQueue.enqueue> = jest
      .spyOn(AIInvestigationQueue, "enqueue")
      .mockResolvedValue(ObjectID.generate());

    return { startRunbookSpy, createdSuggestions, enqueueSpy };
  }

  test("blocks FullAuto runbook execution when policy denies Runbook plane and downgrades when policy requires approval", async () => {
    const { startRunbookSpy, createdSuggestions } = setupRuleEngineBaseline();

    const fullAutoRule: AutoRemediationRule = {
      id: RULE_ID,
      _id: RULE_ID.toString(),
      name: "Auto Restart Pods",
      executionMode: AutoRemediationExecutionMode.FullAuto,
      remediationAction: AutoRemediationAction.Runbooks,
      aiSelectsRunbook: false,
      runbooks: [{ id: RUNBOOK_ID, name: "Restart Pods" }],
    } as unknown as AutoRemediationRule;

    jest
      .spyOn(AutoRemediationRuleService, "findBy")
      .mockResolvedValue([fullAutoRule]);

    const incident: Incident = {
      id: INCIDENT_ID,
      _id: INCIDENT_ID.toString(),
      projectId: PROJECT_ID,
      title: "API 5xx spike",
      monitors: [],
      labels: [],
    } as unknown as Incident;

    // 1. Deny rule blocks runbook execution completely.
    PolicyGatewayService.setProjectRules(PROJECT_ID, [
      {
        id: "deny-runbooks",
        effect: PolicyDecisionEffect.Deny,
        reason: "Automated runbooks paused during migration.",
        scope: { planes: [PolicyExecutionPlane.Runbook] },
      },
    ]);

    await AutoRemediationRuleEngineService.applyRulesToIncident(incident);
    expect(startRunbookSpy).not.toHaveBeenCalled();
    expect(createdSuggestions).toHaveLength(0);

    // 2. RequireApproval rule downgrades FullAuto runbook to Suggested proposal.
    PolicyGatewayService.setProjectRules(PROJECT_ID, [
      {
        id: "approve-runbooks",
        effect: PolicyDecisionEffect.RequireApproval,
        reason: "Runbooks require human approval today.",
        scope: { planes: [PolicyExecutionPlane.Runbook] },
      },
    ]);

    await AutoRemediationRuleEngineService.applyRulesToIncident(incident);
    expect(startRunbookSpy).not.toHaveBeenCalled();
    expect(createdSuggestions).toHaveLength(1);
    expect(createdSuggestions[0]!.status).toBe(
      AutoRemediationSuggestionStatus.Suggested,
    );
    expect(createdSuggestions[0]!.executionMode).toBe(
      AutoRemediationExecutionMode.Suggest,
    );
  });

  test("downgrades unattended cluster remediation to Suggest when InfraAgent policy requires approval, and blocks when denied", async () => {
    const { createdSuggestions, enqueueSpy } = setupRuleEngineBaseline();

    const clusterStatus: KubernetesClusterAiAccessStatus = {
      clusterId: CLUSTER_ID.toString(),
      clusterName: "prod-us",
      runner: {
        id: ObjectID.generate().toString(),
        name: "kubernetes-agent/prod-us",
        isOnline: true,
        canRunAiCommands: true,
      },
      accessMethod: "in_cluster",
      aiAgent: null,
      automaticInvestigation: { incidents: false, alerts: false },
      kubectlAllowlist: [],
      isInvestigationEnabled: true,
      isInvestigationReady: true,
      remediationMode: KubernetesAiRemediationMode.Automatic,
      isRemediationReady: true,
      gaps: [],
      evaluatedAt: FIXED_TIME,
    };

    jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([clusterStatus]);
    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([]);

    const incident: Incident = {
      id: INCIDENT_ID,
      _id: INCIDENT_ID.toString(),
      projectId: PROJECT_ID,
      title: "Pods CrashLoopBackOff",
      monitors: [],
      labels: [],
    } as unknown as Incident;

    // RequireApproval downgrades Automatic cluster round to Suggest.
    PolicyGatewayService.setProjectRules(PROJECT_ID, [
      {
        id: "infra-approval-required",
        effect: PolicyDecisionEffect.RequireApproval,
        reason: "prod-us changes require human review.",
        scope: {
          planes: [PolicyExecutionPlane.InfraAgent],
          resourceTypes: ["KubernetesCluster"],
        },
      },
    ]);

    await AutoRemediationRuleEngineService.applyRulesToIncident(incident);
    expect(createdSuggestions).toHaveLength(1);
    expect(createdSuggestions[0]!.executionMode).toBe(
      AutoRemediationExecutionMode.Suggest,
    );
    expect(enqueueSpy).toHaveBeenCalledTimes(1);

    // Deny blocks cluster remediation entirely.
    createdSuggestions.length = 0;
    enqueueSpy.mockClear();
    PolicyGatewayService.setProjectRules(PROJECT_ID, [
      {
        id: "infra-denied",
        effect: PolicyDecisionEffect.Deny,
        reason: "Cluster remediation frozen.",
        scope: { planes: [PolicyExecutionPlane.InfraAgent] },
      },
    ]);

    await AutoRemediationRuleEngineService.applyRulesToIncident(incident);
    expect(createdSuggestions).toHaveLength(0);
    expect(enqueueSpy).not.toHaveBeenCalled();
  });
});

describe("Integration — CodeFixStartGate wired to PolicyGatewayService", () => {
  function setupStartGateMocks(): void {
    jest
      .spyOn(CodeFixRunRepository, "resolveForNewRun")
      .mockResolvedValue(REPO_ID);
    jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
      plan: PlanType.Growth,
      isSubscriptionUnpaid: false,
    } as never);
    jest.spyOn(CodeTaskGate, "getBlocker").mockResolvedValue(null);
  }

  test("blocks non-reliability FixPerformance during change freeze while exempting reliability FixFromIncident", async () => {
    setupStartGateMocks();

    PolicyGatewayService.setProjectFreezeWindows(PROJECT_ID, [
      {
        id: "freeze-launch",
        name: "Launch Week Freeze",
        startsAt: new Date(Date.now() - 3600_000).toISOString(),
        endsAt: new Date(Date.now() + 3600_000).toISOString(),
      },
    ]);

    const blockedPerf: CodeFixStart = await CodeFixStartGate.check({
      projectId: PROJECT_ID,
      taskType: CodeFixTaskType.FixPerformance,
      taskContext: {
        serviceName: "checkout",
        codeLocations: [{ filePath: "src/cart.ts", lineNumber: 12 }],
      },
    });

    expect(blockedPerf.blocker).not.toBeNull();
    expect(blockedPerf.blocker?.type).toBe(CodeTaskBlockerType.NoPermission);
    expect(blockedPerf.blocker?.message).toContain("Launch Week Freeze");

    const allowedIncidentFix: CodeFixStart = await CodeFixStartGate.check({
      projectId: PROJECT_ID,
      taskType: CodeFixTaskType.FixFromIncident,
      taskContext: { sourceInvestigationRunId: ObjectID.generate().toString() },
      incidentId: INCIDENT_ID,
    });

    expect(allowedIncidentFix.blocker).toBeNull();
  });

  test("blocks sensitive code locations and fails closed on policy reader errors", async () => {
    setupStartGateMocks();

    const sensitiveStart: CodeFixStart = await CodeFixStartGate.check({
      projectId: PROJECT_ID,
      taskType: CodeFixTaskType.FixPerformance,
      taskContext: {
        codeLocations: [{ filePath: "terraform/prod/main.tf", lineNumber: 1 }],
      },
    });

    expect(sensitiveStart.blocker).not.toBeNull();
    expect(sensitiveStart.blocker?.type).toBe(CodeTaskBlockerType.NoPermission);
    expect(sensitiveStart.blocker?.message).toContain("sensitive paths");

    PolicyGatewayService.registerContextLoader(async () => {
      throw new Error("policy backend unreachable");
    });

    const failClosedStart: CodeFixStart = await CodeFixStartGate.check({
      projectId: PROJECT_ID,
      taskType: CodeFixTaskType.FixFromIncident,
      taskContext: {},
      incidentId: INCIDENT_ID,
    });

    expect(failClosedStart.blocker).not.toBeNull();
    expect(failClosedStart.blocker?.message).toContain("failed closed");
  });
});

// Sanity check: confirm PolicyEvaluationRequest type exports cleanly.
const _typeCheck: PolicyEvaluationRequest = {
  projectId: PROJECT_ID.toString(),
  plane: PolicyExecutionPlane.CodeWrite,
  action: "type_check",
  riskTier: PolicyRiskTier.Read,
};
void _typeCheck;
