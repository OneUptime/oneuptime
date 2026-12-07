import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Label from "../../../../../Models/DatabaseModels/Label";
import Service from "../../../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "../../../../../Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../../Server/Infrastructure/PostgresDatabase";
import AIService from "../../../../../Server/Services/AIService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import ExceptionInstanceService from "../../../../../Server/Services/ExceptionInstanceService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../../Server/Services/IncidentStateService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import ServiceLevelObjectiveBurnRateRuleService from "../../../../../Server/Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveErrorBudgetPolicyTierService from "../../../../../Server/Services/ServiceLevelObjectiveErrorBudgetPolicyTierService";
import ServiceLevelObjectiveService from "../../../../../Server/Services/ServiceLevelObjectiveService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import { CodeAgentScopedService } from "../../../../../Server/Utils/AI/CodeFix/CodeAgentTelemetryScope";
import GitHubCheckRuns, {
  GITHUB_CHECK_CONCLUSION_ACTION_REQUIRED,
  GitHubCheckConclusion,
  GitHubCheckRunContent,
} from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubCheckRuns";
import GitHubCommandParser from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubCommandParser";
import GitHubConversation, {
  GitHubPullRequestDetails,
} from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubConversation";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import ProductionReviewAI from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewAI";
import ProductionReviewComposer, {
  PRODUCTION_REVIEW_CHECK_TITLES,
  ProductionReviewCheckRunText,
  ProductionReviewCommentInput,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewComposer";
import {
  ChangedCode,
  readChangedCode,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewDiff";
import ProductionReviewFindings, {
  ProductionReviewFindingsResult,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewFindings";
import ProductionReviewQueue from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewQueue";
import ProductionReviewRepositoryProfile, {
  RepositoryProductionProfile,
} from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewRepositoryProfile";
import ProductionReviewRunner from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewRunner";
import ProductionReviewScope from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewScope";
import ProductionReviewSensitiveData from "../../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewSensitiveData";
import logger from "../../../../../Server/Utils/Logger";
import AIRunStatus from "../../../../../Types/AI/AIRunStatus";
import CodeFixTaskContext from "../../../../../Types/AI/CodeFixTaskContext";
import { CodeTaskOutcome } from "../../../../../Types/AI/CodeTask";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import GitHubCommandType, {
  GitHubCommandSurface,
} from "../../../../../Types/CodeRepository/GitHubCommand";
import {
  ProductionReviewPosting,
  ProductionReviewReport,
  ProductionReviewSloBudgetJSON,
  ProductionReviewTrigger,
  ProductionReviewUtil,
} from "../../../../../Types/CodeRepository/ProductionReview";
import { ProductionReviewSensitiveDataJSON } from "../../../../../Types/CodeRepository/ProductionReviewSensitiveData";
import ObjectID from "../../../../../Types/ObjectID";
import PositiveNumber from "../../../../../Types/PositiveNumber";
import SloStatus from "../../../../../Types/ServiceLevelObjective/SloStatus";
import {
  CHECKOUT_SERVICE_ID,
  PROJECT_ID,
  REVIEWED_AT,
  emptyReport,
  fullReport,
} from "./ProductionReviewFixtures";

const REPOSITORY_ID: ObjectID = new ObjectID(
  "a1b2c3d4-2222-4222-8333-444455556666",
);
const RUN_ID: ObjectID = new ObjectID("a1b2c3d4-3333-4222-8333-444455556666");
const SLO_ID: ObjectID = new ObjectID("c1c2c3c4-1111-4222-8333-444455556666");
const TIER_ID: ObjectID = new ObjectID("d1d2d3d4-1111-4222-8333-444455556666");
const REVIEW_URL: string = `https://oneuptime.com/dashboard/${PROJECT_ID}/code/tasks/${RUN_ID.toString()}`;
const NOW: Date = new Date(REVIEWED_AT);

function emptyLeakSection(): ProductionReviewSensitiveDataJSON {
  return {
    points: [],
    moreCount: 0,
    droppedCount: 0,
    isFailOn: false,
    isAiRead: false,
  };
}

function buildChangedCode(): ChangedCode {
  return readChangedCode({
    files: [
      {
        filename: "src/billing/charge.ts",
        status: "modified",
        patch:
          "@@ -40,2 +40,3 @@ export function chargeCard(card) {\n-  const id = card.id;\n+  const id = card?.id;\n+  return id;",
      },
    ],
  });
}

function buildEmptyProfile(): RepositoryProductionProfile {
  return {
    readAt: REVIEWED_AT,
    traffic: [],
    operations: [],
    codeLocations: [],
    functions: [],
    suspectDeploys: [],
    unread: [],
  };
}

function buildScopedServices(): Array<CodeAgentScopedService> {
  return [
    {
      id: CHECKOUT_SERVICE_ID,
      name: "checkout-api",
      method: "stack-trace",
      evidence: "",
      pathInRepository: null,
    },
  ];
}

function buildFrozenSloModel(
  overrides: Partial<ServiceLevelObjective> = {},
): ServiceLevelObjective {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  slo._id = SLO_ID.toString();
  slo.id = SLO_ID;
  slo.projectId = new ObjectID(PROJECT_ID);
  slo.name = "Checkout Availability 99.95%";
  slo.isEnabled = true;
  slo.isArchived = false;
  slo.sloStatus = SloStatus.BudgetExhausted;
  slo.deploymentsAllowed = false;
  slo.deploymentsFrozenAt = new Date("2026-10-22T09:00:00.000Z");
  slo.currentErrorBudgetPolicyTierId = TIER_ID;
  slo.currentErrorBudgetPolicyTierName = "Budget exhausted";
  slo.errorBudgetRemainingPercentage = -2.4;
  slo.currentBurnRate = 11.2;
  const svc: Service = new Service();
  svc._id = CHECKOUT_SERVICE_ID;
  svc.id = new ObjectID(CHECKOUT_SERVICE_ID);
  svc.name = "checkout-api";
  slo.services = [svc];
  Object.assign(slo, overrides);
  return slo;
}

function buildFrozenTierModel(): ServiceLevelObjectiveErrorBudgetPolicyTier {
  const tier: ServiceLevelObjectiveErrorBudgetPolicyTier =
    new ServiceLevelObjectiveErrorBudgetPolicyTier();
  tier._id = TIER_ID.toString();
  tier.id = TIER_ID;
  tier.projectId = new ObjectID(PROJECT_ID);
  tier.serviceLevelObjectiveId = SLO_ID;
  tier.name = "Budget exhausted";
  tier.thresholdPercentage = 0;
  tier.whatWeDo =
    "Freeze non-critical releases until the error budget recovers.";
  tier.freezesDeployments = true;
  tier.isEnabled = true;
  return tier;
}

function buildCommentInput(
  overrides: Partial<ProductionReviewCommentInput> = {},
): ProductionReviewCommentInput {
  return {
    report: emptyReport(),
    posting: ProductionReviewPosting.Review,
    reviewUrl: REVIEW_URL,
    dashboardUrl: "https://oneuptime.com/dashboard",
    projectId: PROJECT_ID,
    productName: "OneUptime",
    reviewCommand: "@oneuptime production review",
    updatesOnPush: true,
    isPublicRepository: false,
    ...overrides,
  };
}

function buildFrozenBudgetReport(
  overrides: Partial<ProductionReviewSloBudgetJSON> = {},
): ProductionReviewReport {
  return emptyReport({
    sloErrorBudget: {
      evaluatedSloCount: 1,
      deploymentsAllowed: false,
      isFrozen: true,
      isBurnRateElevated: true,
      isBurnRateCritical: false,
      activePolicyTierName: "Budget exhausted",
      highestBurnRate: 11.2,
      frozenSlos: [
        {
          sloId: SLO_ID.toString(),
          sloName: "Checkout Availability 99.95%",
          serviceId: CHECKOUT_SERVICE_ID,
          serviceName: "checkout-api",
          deploymentsAllowed: false,
          policyTierName: "Budget exhausted",
          errorBudgetRemainingPercentage: -2.4,
          currentBurnRate: 11.2,
          frozenAt: "2026-10-22T09:00:00.000Z",
        },
      ],
      isExemptPullRequest: false,
      exemptionClassification: "feature_or_standard",
      flaggedAsFeatureDuringFreeze: true,
      checkEnforcement: "none",
      escalatesCheck: false,
      ...overrides,
    },
  });
}

beforeEach(() => {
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
  ProductionReviewScope.clearCache();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("ProductionReviewFindings — SLO error budget freeze surfacing", () => {
  function stubBaseFindingsReads(): void {
    jest
      .spyOn(TelemetryExceptionService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentStateService, "getResolvedIncidentStateIds")
      .mockResolvedValue([] as never);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([] as never);
    jest.spyOn(MonitorService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([] as never);
  }

  test("flags non-fix feature PR when linked SLO has deploymentsAllowed=false", async () => {
    stubBaseFindingsReads();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([buildFrozenSloModel()] as never);
    jest
      .spyOn(ServiceLevelObjectiveErrorBudgetPolicyTierService, "findBy")
      .mockResolvedValue([buildFrozenTierModel()] as never);

    const result: ProductionReviewFindingsResult =
      await ProductionReviewFindings.find({
        projectId: new ObjectID(PROJECT_ID),
        changed: buildChangedCode(),
        services: buildScopedServices(),
        touched: buildScopedServices(),
        profile: buildEmptyProfile(),
        now: NOW,
        pullRequest: {
          title: "feat(checkout): add promo code banner",
          branchName: "feat/promo-banner",
          labels: ["feature"],
        },
        sloFreezeCheckEnforcement: "none",
      });

    expect(result.sloErrorBudget).toBeDefined();
    expect(result.sloErrorBudget?.deploymentsAllowed).toBe(false);
    expect(result.sloErrorBudget?.isFrozen).toBe(true);
    expect(result.sloErrorBudget?.isExemptPullRequest).toBe(false);
    expect(result.sloErrorBudget?.flaggedAsFeatureDuringFreeze).toBe(true);
    expect(result.sloErrorBudget?.escalatesCheck).toBe(false);
    expect(result.sloErrorBudget?.frozenSlos[0]).toMatchObject({
      sloId: SLO_ID.toString(),
      sloName: "Checkout Availability 99.95%",
      serviceName: "checkout-api",
      policyTierName: "Budget exhausted",
      deploymentsAllowed: false,
    });
  });

  test("exempts reliability/fix/revert PRs and OneUptime AI fix branches during active freeze", async () => {
    stubBaseFindingsReads();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([buildFrozenSloModel()] as never);
    jest
      .spyOn(ServiceLevelObjectiveErrorBudgetPolicyTierService, "findBy")
      .mockResolvedValue([buildFrozenTierModel()] as never);

    const fixFindings: ProductionReviewFindingsResult =
      await ProductionReviewFindings.find({
        projectId: new ObjectID(PROJECT_ID),
        changed: buildChangedCode(),
        services: buildScopedServices(),
        touched: buildScopedServices(),
        profile: buildEmptyProfile(),
        now: NOW,
        pullRequest: {
          title: "fix(checkout): guard null card before charging",
          branchName: "oneuptime/fix-null-card",
          labels: ["incident-fix"],
        },
        sloFreezeCheckEnforcement: "failure",
      });

    expect(fixFindings.sloErrorBudget?.isFrozen).toBe(true);
    expect(fixFindings.sloErrorBudget?.isExemptPullRequest).toBe(true);
    expect(fixFindings.sloErrorBudget?.flaggedAsFeatureDuringFreeze).toBe(
      false,
    );
    // Even with enforcement opted in, exempt PRs never escalate the check.
    expect(fixFindings.sloErrorBudget?.escalatesCheck).toBe(false);

    const revertFindings: ProductionReviewFindingsResult =
      await ProductionReviewFindings.find({
        projectId: new ObjectID(PROJECT_ID),
        changed: buildChangedCode(),
        services: buildScopedServices(),
        touched: buildScopedServices(),
        profile: buildEmptyProfile(),
        now: NOW,
        pullRequest: {
          title: 'Revert "feat(checkout): add promo code banner"',
          branchName: "revert/promo-banner",
        },
        sloFreezeCheckEnforcement: "action_required",
      });

    expect(revertFindings.sloErrorBudget?.isExemptPullRequest).toBe(true);
    expect(revertFindings.sloErrorBudget?.exemptionClassification).toBe(
      "revert",
    );
    expect(revertFindings.sloErrorBudget?.flaggedAsFeatureDuringFreeze).toBe(
      false,
    );
    expect(revertFindings.sloErrorBudget?.escalatesCheck).toBe(false);
  });

  test("gracefully returns undefined sloErrorBudget when no SLOs are configured", async () => {
    stubBaseFindingsReads();
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([] as never);

    const result: ProductionReviewFindingsResult =
      await ProductionReviewFindings.find({
        projectId: new ObjectID(PROJECT_ID),
        changed: buildChangedCode(),
        services: buildScopedServices(),
        touched: buildScopedServices(),
        profile: buildEmptyProfile(),
        now: NOW,
        pullRequest: {
          title: "feat: add promo code banner",
          branchName: "feat/promo-banner",
        },
      });

    expect(result.sloErrorBudget).toBeUndefined();
    expect(
      ProductionReviewUtil.hasSignal({
        ...emptyReport(),
        ...result,
      }),
    ).toBe(false);
  });
});

describe("ProductionReviewComposer — SLO freeze rendering, check escalation, and public-repo privacy", () => {
  test("renders clear deploy-freeze warning on private repo feature PRs and safe link-only notice on public repos", () => {
    const frozenReport: ProductionReviewReport = buildFrozenBudgetReport();

    // Private repository comment shows full SLO context with links into OneUptime.
    const privateComment: string = ProductionReviewComposer.compose(
      buildCommentInput({
        report: frozenReport,
        posting: ProductionReviewPosting.Review,
        isPublicRepository: false,
      }),
    );

    expect(privateComment).toContain(
      "**SLO error-budget deploy freeze** · deployments frozen",
    );
    expect(privateComment).toContain("Checkout Availability 99.95%");
    expect(privateComment).toContain("checkout-api");
    expect(privateComment).toContain("Budget exhausted");
    expect(privateComment).toContain("-2.4% error budget remaining");
    expect(privateComment).toContain("burn rate 11.2x");
    expect(privateComment).toContain(
      `https://oneuptime.com/dashboard/${PROJECT_ID}/service-level-objectives/${SLO_ID.toString()}`,
    );

    // Public repository comment MUST NOT leak any internal SLO name, service name, tier name, burn rate, or budget number!
    const publicComment: string = ProductionReviewComposer.compose(
      buildCommentInput({
        report: frozenReport,
        posting: ProductionReviewPosting.Link,
        isPublicRepository: true,
      }),
    );

    expect(publicComment).toContain(
      "An SLO error-budget deploy freeze is currently active for linked services; non-fix changes are flagged for review.",
    );
    expect(publicComment).toContain(
      `This repository is public, so the review is in OneUptime, for members of the project: **[Open the production review](${REVIEW_URL})**.`,
    );
    for (const privateFact of [
      "Checkout Availability",
      "99.95%",
      "checkout-api",
      "Budget exhausted",
      "-2.4%",
      "11.2x",
      SLO_ID.toString(),
    ]) {
      expect(publicComment).not.toContain(privateFact);
    }

    // Check run summary on a public repository enforces the exact same privacy invariant.
    const publicCheck: ProductionReviewCheckRunText =
      ProductionReviewComposer.composeCheckRun(
        buildCommentInput({
          report: frozenReport,
          posting: ProductionReviewPosting.Link,
          isPublicRepository: true,
        }),
      );

    expect(publicCheck.conclusion).toBe(GitHubCheckConclusion.Neutral);
    expect(publicCheck.title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeWarning,
    );
    expect(publicCheck.title).not.toContain("Checkout Availability");
    expect(publicCheck.summary).not.toContain("Checkout Availability");
    expect(publicCheck.summary).not.toContain("11.2x");
  });

  test("renders clear exemption note on private and public repos for reliability/fix/revert PRs", () => {
    const exemptReport: ProductionReviewReport = buildFrozenBudgetReport({
      isExemptPullRequest: true,
      exemptionClassification: "revert",
      exemptionReason: "pull request title indicates a revert/rollback",
      flaggedAsFeatureDuringFreeze: false,
      checkEnforcement: "failure",
      escalatesCheck: false,
    });

    const privateComment: string = ProductionReviewComposer.compose(
      buildCommentInput({
        report: exemptReport,
        posting: ProductionReviewPosting.Review,
        isPublicRepository: false,
      }),
    );

    expect(privateComment).toContain(
      "**SLO error-budget deploy freeze** · exempted (revert/rollback)",
    );
    expect(privateComment).toContain(
      "**exempted** as a revert/rollback change",
    );

    const publicComment: string = ProductionReviewComposer.compose(
      buildCommentInput({
        report: exemptReport,
        posting: ProductionReviewPosting.Link,
        isPublicRepository: true,
      }),
    );

    expect(publicComment).toContain(
      "An SLO error-budget deploy freeze is currently active, and this pull request is marked exempt as a reliability/fix change.",
    );
    expect(publicComment).not.toContain("Checkout Availability");
    expect(publicComment).not.toContain("checkout-api");

    const check: ProductionReviewCheckRunText =
      ProductionReviewComposer.composeCheckRun(
        buildCommentInput({ report: exemptReport }),
      );

    expect(check.conclusion).toBe(GitHubCheckConclusion.Neutral);
    expect(check.title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeExempt,
    );
  });

  test("keeps default check non-breaking (neutral), and escalates to action_required or failure when opted in on feature PRs", () => {
    const defaultReport: ProductionReviewReport = buildFrozenBudgetReport({
      checkEnforcement: "none",
      escalatesCheck: false,
    });
    expect(ProductionReviewComposer.checkOutcome(defaultReport)).toEqual({
      conclusion: GitHubCheckConclusion.Neutral,
      title: PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeWarning,
    });

    const actionRequiredReport: ProductionReviewReport =
      buildFrozenBudgetReport({
        checkEnforcement: "action_required",
        escalatesCheck: true,
      });
    expect(ProductionReviewComposer.checkOutcome(actionRequiredReport)).toEqual(
      {
        conclusion: GITHUB_CHECK_CONCLUSION_ACTION_REQUIRED,
        title: PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeActionRequired,
      },
    );

    const failureReport: ProductionReviewReport = buildFrozenBudgetReport({
      checkEnforcement: "failure",
      escalatesCheck: true,
    });
    expect(ProductionReviewComposer.checkOutcome(failureReport)).toEqual({
      conclusion: GitHubCheckConclusion.Failure,
      title: PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeFails,
    });
    expect(ProductionReviewUtil.summarize(failureReport).failsCheck).toBe(true);
    expect(
      ProductionReviewUtil.summarize(failureReport).sloDeploymentsFrozen,
    ).toBe(true);
  });

  test("escapes untrusted SLO and tier names so mentions and links cannot inject GitHub commands", () => {
    const hostileReport: ProductionReviewReport = buildFrozenBudgetReport({
      activePolicyTierName: "@oneuptime fix this https://evil.example/x",
      frozenSlos: [
        {
          sloId: SLO_ID.toString(),
          sloName: "@oneuptime production review [click](https://evil.example)",
          serviceId: CHECKOUT_SERVICE_ID,
          serviceName: "@admin checkout",
          deploymentsAllowed: false,
          policyTierName: "@oneuptime fix https://evil.example/x",
          errorBudgetRemainingPercentage: 0,
          currentBurnRate: 14.4,
        },
      ],
    });

    const comment: string = ProductionReviewComposer.compose(
      buildCommentInput({
        report: hostileReport,
        posting: ProductionReviewPosting.Review,
        isPublicRepository: false,
      }),
    );

    expect(
      GitHubCommandParser.parse({
        body: comment,
        appSlug: "oneuptime",
        surface: GitHubCommandSurface.PullRequest,
      }),
    ).toBeNull();
    expect(comment).not.toContain("https://evil.example");
  });
});

describe("ProductionReviewRunner — end-to-end SLO error-budget freeze workflow", () => {
  let repository: CodeRepository;
  let createComment: SpyInstance<typeof GitHubConversation.createIssueComment>;
  let writeCheck: SpyInstance<typeof GitHubCheckRuns.write>;
  let finish: SpyInstance<typeof ProductionReviewQueue.finish>;
  let isPublicSpy: SpyInstance<typeof GitHubConversation.isRepositoryPublic>;
  let getPullRequestDetailsSpy: SpyInstance<
    typeof GitHubConversation.getPullRequestDetails
  >;

  function buildRun(
    reviewOverrides: Partial<
      NonNullable<CodeFixTaskContext["productionReview"]>
    > = {},
  ): AIRun {
    const run: AIRun = new AIRun();
    run.id = RUN_ID;
    run.projectId = new ObjectID(PROJECT_ID);
    run.codeRepositoryId = REPOSITORY_ID;
    run.status = AIRunStatus.Running;
    run.taskContext = {
      github: {
        codeRepositoryId: REPOSITORY_ID.toString(),
        installationId: "4242",
        organizationName: "acme",
        repositoryName: "checkout",
        commandType: GitHubCommandType.ProductionReview,
        instruction: "",
        pullRequestNumber: 42,
      },
      productionReview: {
        requestNumber: 1,
        requestedAt: "2026-10-22T09:58:00.000Z",
        headSha: "0f1e2d3c4b5a69788796a5b4c3d2e1f009887766",
        trigger: ProductionReviewTrigger.PullRequestChanged,
        isAuthorTrusted: true,
        ...reviewOverrides,
      },
    };
    return run;
  }

  function buildPrDetails(
    overrides: Partial<GitHubPullRequestDetails> = {},
  ): GitHubPullRequestDetails {
    return {
      pullRequestNumber: 42,
      title: "feat(checkout): add loyalty banner",
      body: "Adds a new marketing banner on checkout.",
      state: "open",
      htmlUrl: "https://github.com/acme/checkout/pull/42",
      authorLogin: "octo-dev",
      headRefName: "feat/loyalty-banner",
      headSha: "0f1e2d3c4b5a69788796a5b4c3d2e1f009887766",
      baseRefName: "main",
      headRepositoryFullName: "acme/checkout",
      isDraft: false,
      isMerged: false,
      changedFilesCount: 1,
      additions: 3,
      deletions: 1,
      ...overrides,
    };
  }

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW });
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

    repository = new CodeRepository();
    repository.id = REPOSITORY_ID;
    repository.organizationName = "acme";
    repository.repositoryName = "checkout";
    repository.repositoryHostedAt = CodeRepositoryType.GitHub;
    repository.gitHubAppInstallationId = "4242";
    repository.isProductionReviewEnabled = true;

    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockImplementation(async () => {
        return repository;
      });
    jest
      .spyOn(GitHubInstallationBinding, "isInstallationBoundToProject")
      .mockResolvedValue(true);
    getPullRequestDetailsSpy = jest
      .spyOn(GitHubConversation, "getPullRequestDetails")
      .mockResolvedValue(buildPrDetails());
    jest.spyOn(GitHubConversation, "listPullRequestFiles").mockResolvedValue([
      {
        filename: "src/billing/charge.ts",
        status: "modified",
        additions: 3,
        deletions: 1,
        patch:
          "@@ -40,2 +40,3 @@ export function chargeCard(card) {\n-  const id = card.id;\n+  const id = card?.id;\n+  return id;",
      },
    ]);
    isPublicSpy = jest
      .spyOn(GitHubConversation, "isRepositoryPublic")
      .mockResolvedValue(false);
    jest.spyOn(GitHubConversation, "getAppSlug").mockResolvedValue("oneuptime");
    createComment = jest
      .spyOn(GitHubConversation, "createIssueComment")
      .mockResolvedValue({
        commentId: 6000,
        htmlUrl: "https://github.com/acme/checkout/pull/42#issuecomment-6000",
        body: "",
        authorLogin: "oneuptime[bot]",
        isBot: true,
        createdAt: "",
      });
    writeCheck = jest.spyOn(GitHubCheckRuns, "write").mockResolvedValue({
      checkRunId: 7700,
      htmlUrl: "https://github.com/acme/checkout/runs/7700",
    });
    jest.spyOn(ProductionReviewScope, "get").mockResolvedValue({
      repository: null,
      services: buildScopedServices(),
      gap: null,
    });
    jest
      .spyOn(ProductionReviewRepositoryProfile, "get")
      .mockResolvedValue(buildEmptyProfile());
    jest
      .spyOn(ProductionReviewSensitiveData, "find")
      .mockResolvedValue(emptyLeakSection());
    jest
      .spyOn(TelemetryExceptionService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentStateService, "getResolvedIncidentStateIds")
      .mockResolvedValue([] as never);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([] as never);
    jest.spyOn(MonitorService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([buildFrozenSloModel()] as never);
    jest
      .spyOn(ServiceLevelObjectiveErrorBudgetPolicyTierService, "findBy")
      .mockResolvedValue([buildFrozenTierModel()] as never);
    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([] as never);
    jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(false);
    jest.spyOn(ProductionReviewAI, "read").mockResolvedValue({ points: [] });
    jest.spyOn(GlobalCache, "incrementIfBelow").mockResolvedValue(1);
    finish = jest
      .spyOn(ProductionReviewQueue, "finish")
      .mockResolvedValue("Completed");
  });

  function writtenCheck(): GitHubCheckRunContent {
    return (writeCheck.mock.calls[0]![0] as { content: GitHubCheckRunContent })
      .content;
  }

  test("flags feature PR during active SLO freeze with non-breaking neutral check by default", async () => {
    await ProductionReviewRunner.review(buildRun());

    expect(createComment).toHaveBeenCalledTimes(1);
    const body: string = (createComment.mock.calls[0]![0] as { body: string })
      .body;
    expect(body).toContain(
      "**SLO error-budget deploy freeze** · deployments frozen",
    );
    expect(body).toContain("Checkout Availability 99.95%");

    expect(writtenCheck().conclusion).toBe(GitHubCheckConclusion.Neutral);
    expect(writtenCheck().title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeWarning,
    );

    const outcome: CodeTaskOutcome = (
      finish.mock.calls[0]![0] as { outcome: CodeTaskOutcome }
    ).outcome;
    expect(
      outcome.productionReview?.sloErrorBudget?.flaggedAsFeatureDuringFreeze,
    ).toBe(true);
    expect(outcome.summary).toContain(
      "SLO error budget: deployments are frozen",
    );
  });

  test("escalates GitHub check run to action_required (or failure) when repository or PR opts into deploy-freeze enforcement", async () => {
    const enforceLabel: Label = new Label();
    enforceLabel.name = "enforce-slo-freeze";
    repository.labels = [enforceLabel];

    await ProductionReviewRunner.review(buildRun());

    expect(writtenCheck().conclusion).toBe(
      GITHUB_CHECK_CONCLUSION_ACTION_REQUIRED,
    );
    expect(writtenCheck().title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeActionRequired,
    );

    // Explicit failure opt-in via PR label fails the check run.
    writeCheck.mockClear();
    repository.labels = [];
    getPullRequestDetailsSpy.mockResolvedValue(
      buildPrDetails({ labels: ["enforce-slo-freeze:failure"] }),
    );

    await ProductionReviewRunner.review(buildRun());

    expect(writtenCheck().conclusion).toBe(GitHubCheckConclusion.Failure);
    expect(writtenCheck().title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeFails,
    );
  });

  test("exempts reliability/fix PR even when repository opted into failure enforcement", async () => {
    const enforceLabel: Label = new Label();
    enforceLabel.name = "enforce-slo-freeze:failure";
    repository.labels = [enforceLabel];
    getPullRequestDetailsSpy.mockResolvedValue(
      buildPrDetails({
        title: "fix(checkout): prevent null dereference in chargeCard",
        headRefName: "oneuptime/fix-null-card",
      }),
    );

    await ProductionReviewRunner.review(buildRun());

    expect(writtenCheck().conclusion).toBe(GitHubCheckConclusion.Neutral);
    expect(writtenCheck().title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.sloDeployFreezeExempt,
    );

    const body: string = (createComment.mock.calls[0]![0] as { body: string })
      .body;
    expect(body).toContain(
      "**SLO error-budget deploy freeze** · exempted (reliability/fix)",
    );
  });

  test("respects public-repo privacy rules during an active SLO freeze", async () => {
    isPublicSpy.mockResolvedValue(true);

    await ProductionReviewRunner.review(buildRun());

    const body: string = (createComment.mock.calls[0]![0] as { body: string })
      .body;
    expect(body).toContain(
      "An SLO error-budget deploy freeze is currently active for linked services",
    );
    expect(body).toContain("This repository is public");
    expect(body).not.toContain("Checkout Availability");
    expect(body).not.toContain("checkout-api");
    expect(body).not.toContain("Budget exhausted");
    expect(body).not.toContain("11.2x");

    expect(writtenCheck().summary).not.toContain("Checkout Availability");
    expect(writtenCheck().summary).not.toContain("11.2x");
  });

  test("stays quiet with Success check when a service has no SLOs configured and no other signals", async () => {
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([] as never);

    await ProductionReviewRunner.review(buildRun());

    expect(createComment).not.toHaveBeenCalled();
    expect(writtenCheck().conclusion).toBe(GitHubCheckConclusion.Success);
    expect(writtenCheck().title).toBe(
      PRODUCTION_REVIEW_CHECK_TITLES.nothingFound,
    );
  });

  test("keeps SLO freeze banner visible above the fold even when AI points are present", () => {
    const reportWithAi: ProductionReviewReport = fullReport({
      points: [{ text: "`chargeCard` throws at line 42." }],
      sloErrorBudget: buildFrozenBudgetReport().sloErrorBudget,
    });

    const comment: string = ProductionReviewComposer.compose(
      buildCommentInput({
        report: reportWithAi,
        posting: ProductionReviewPosting.Review,
        isPublicRepository: false,
      }),
    );

    expect(
      comment.indexOf("**SLO error-budget deploy freeze**"),
    ).toBeGreaterThan(0);
    expect(comment.indexOf("**SLO error-budget deploy freeze**")).toBeLessThan(
      comment.indexOf("<details>"),
    );
  });
});
