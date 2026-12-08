import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Project from "../../../../Models/DatabaseModels/Project";
import Service from "../../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "../../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "../../../../Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import MonitorService from "../../../../Server/Services/MonitorService";
import ProjectService from "../../../../Server/Services/ProjectService";
import ScheduledMaintenanceService from "../../../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../../../Server/Services/ScheduledMaintenanceStateService";
import ServiceLevelObjectiveBurnRateRuleService from "../../../../Server/Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveErrorBudgetPolicyTierService from "../../../../Server/Services/ServiceLevelObjectiveErrorBudgetPolicyTierService";
import ServiceLevelObjectiveService from "../../../../Server/Services/ServiceLevelObjectiveService";
import ProductionReviewScope from "../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewScope";
import logger from "../../../../Server/Utils/Logger";
import PolicyGatewayService from "../../../../Server/Utils/Policy/PolicyGatewayService";
import SloBudgetPolicyCheck, {
  PullRequestClassificationResult,
  SLO_CRITICAL_BURN_RATE_THRESHOLD,
  SLO_HIGH_BURN_RATE_THRESHOLD,
  SloErrorBudgetCheckResult,
  SloErrorBudgetEvaluation,
  classifyPullRequest,
  evaluateSloErrorBudgetState,
  isReliabilityOrFixPullRequest,
  resolveSloFreezeCheckEnforcement,
} from "../../../../Server/Utils/Policy/SloBudgetPolicyCheck";
import ObjectID from "../../../../Types/ObjectID";
import {
  PolicyActionCategory,
  PolicyDecisionEffect,
  PolicyDecisionReason,
  PolicyDecisionReasonCode,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../../../Types/Policy/PolicyGateway";
import SloStatus from "../../../../Types/ServiceLevelObjective/SloStatus";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SERVICE_CHECKOUT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const SERVICE_BILLING_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const REPO_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");
const SLO_AVAILABILITY_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const SLO_LATENCY_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const TIER_EXHAUSTED_ID: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);
const TIER_RELIABILITY_FIRST_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const BURN_RULE_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const FIXED_TIME: string = "2026-12-07T15:00:00.000Z";

function buildSloModel(
  overrides: Partial<ServiceLevelObjective> = {},
): ServiceLevelObjective {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  slo._id = SLO_AVAILABILITY_ID.toString();
  slo.id = SLO_AVAILABILITY_ID;
  slo.projectId = PROJECT_ID;
  slo.name = "Checkout Availability 99.9%";
  slo.isEnabled = true;
  slo.isArchived = false;
  slo.sloStatus = SloStatus.Healthy;
  slo.deploymentsAllowed = true;
  slo.errorBudgetRemainingPercentage = 85;
  slo.currentBurnRate = 0.5;
  const svc: Service = new Service();
  svc._id = SERVICE_CHECKOUT_ID.toString();
  svc.id = SERVICE_CHECKOUT_ID;
  svc.name = "checkout-api";
  slo.services = [svc];
  Object.assign(slo, overrides);
  return slo;
}

function buildTierModel(
  overrides: Partial<ServiceLevelObjectiveErrorBudgetPolicyTier> = {},
): ServiceLevelObjectiveErrorBudgetPolicyTier {
  const tier: ServiceLevelObjectiveErrorBudgetPolicyTier =
    new ServiceLevelObjectiveErrorBudgetPolicyTier();
  tier._id = TIER_EXHAUSTED_ID.toString();
  tier.id = TIER_EXHAUSTED_ID;
  tier.projectId = PROJECT_ID;
  tier.serviceLevelObjectiveId = SLO_AVAILABILITY_ID;
  tier.name = "Budget exhausted";
  tier.thresholdPercentage = 0;
  tier.whatWeDo = "Freeze non-critical releases until budget recovers.";
  tier.freezesDeployments = true;
  tier.isEnabled = true;
  Object.assign(tier, overrides);
  return tier;
}

function buildBurnRateRuleModel(
  overrides: Partial<ServiceLevelObjectiveBurnRateRule> = {},
): ServiceLevelObjectiveBurnRateRule {
  const rule: ServiceLevelObjectiveBurnRateRule =
    new ServiceLevelObjectiveBurnRateRule();
  rule._id = BURN_RULE_ID.toString();
  rule.id = BURN_RULE_ID;
  rule.projectId = PROJECT_ID;
  rule.serviceLevelObjectiveId = SLO_AVAILABILITY_ID;
  rule.name = "Fast burn 14.4x";
  rule.isEnabled = true;
  rule.burnRateThreshold = 14.4;
  rule.longWindowInMinutes = 60;
  rule.shortWindowInMinutes = 5;
  rule.shouldCreateIncident = false;
  Object.assign(rule, overrides);
  return rule;
}

beforeEach(() => {
  PolicyGatewayService.resetForTests();
  ProductionReviewScope.clearCache();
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
  ProductionReviewScope.clearCache();
  jest.restoreAllMocks();
});

describe("isReliabilityOrFixPullRequest & classifyPullRequest", () => {
  test.each([
    ["fix: guard null card", "reliability_fix"],
    ["fix(checkout): prevent 500 on empty cart", "reliability_fix"],
    ["fix!: stop retry storm in billing", "reliability_fix"],
    ["Fix crash when payment token is expired", "reliability_fix"],
    ["hotfix: pin checkout connection pool limit", "reliability_fix"],
    ["HOTFIX(payments): stop double charge", "reliability_fix"],
    ["bugfix: prevent deadlock in queue worker", "reliability_fix"],
    ["reliability: add circuit breaker for stripe client", "reliability_fix"],
    ["Improve checkout reliability under burst traffic", "reliability_fix"],
    ["[incident] mitigate checkout API latency spike", "reliability_fix"],
    ["[exception] handle TypeError in chargeCard", "reliability_fix"],
    ["Incident fix for checkout timeout", "reliability_fix"],
    ["Exception fix in billing webhook", "reliability_fix"],
    ['Revert "feat: launch loyalty points banner"', "revert"],
    ["revert(checkout): roll back promo pricing", "revert"],
    ["Rollback v2.3.1 payment pipeline", "revert"],
    ["security: patch JWT signature verification", "security_fix"],
    ["Patch CVE-2026-4412 in cookie parser", "security_fix"],
  ])(
    "detects reliability/fix/revert/security title %p as %p",
    (title: string, expectedClassification: string) => {
      const result: PullRequestClassificationResult = classifyPullRequest({
        title,
      });

      expect(result.isReliabilityOrFix).toBe(true);
      expect(result.classification).toBe(expectedClassification);
      expect(isReliabilityOrFixPullRequest({ title })).toBe(true);
    },
  );

  test.each([
    ["oneuptime/fix-null-check", "reliability_fix"],
    ["oneuptime/incident-42", "reliability_fix"],
    ["oneuptime-fix-timeout", "reliability_fix"],
    ["oneuptime-ai/fix-checkout-500", "reliability_fix"],
    ["oneuptime-revert-pr-42-a1b2c3d", "revert"],
    ["oneuptime-ai/revert-pr-99", "revert"],
    ["fix/card-null", "reliability_fix"],
    ["hotfix/payments-outage", "reliability_fix"],
    ["bugfix/queue-leak", "reliability_fix"],
    ["reliability/circuit-breaker", "reliability_fix"],
    ["incident/inc-45-mitigation", "reliability_fix"],
    ["revert/loyalty-banner", "revert"],
    ["rollback/v2-deploy", "revert"],
    ["security/patch-jwt", "security_fix"],
  ])(
    "detects fix/revert/OneUptime AI fix branch %p as %p",
    (branchName: string, expectedClassification: string) => {
      const result: PullRequestClassificationResult = classifyPullRequest({
        title: "Update checkout handler",
        branchName,
      });

      expect(result.isReliabilityOrFix).toBe(true);
      expect(result.classification).toBe(expectedClassification);
    },
  );

  test.each([
    [["fix"], "reliability_fix"],
    [["bug"], "reliability_fix"],
    [["hotfix"], "reliability_fix"],
    [["reliability"], "reliability_fix"],
    [["incident-fix"], "reliability_fix"],
    [["exception-fix"], "reliability_fix"],
    [["sev1"], "reliability_fix"],
    [["p0"], "reliability_fix"],
    [["type: bugfix"], "reliability_fix"],
    [["kind/reliability"], "reliability_fix"],
    [["deploy-freeze-exempt"], "reliability_fix"],
    [["revert"], "revert"],
    [["rollback"], "revert"],
    [["security"], "security_fix"],
  ])(
    "detects reliability/fix/revert labels %p as %p",
    (labels: Array<string>, expectedClassification: string) => {
      const result: PullRequestClassificationResult = classifyPullRequest({
        title: "Update checkout service",
        branchName: "user/change-123",
        labels,
      });

      expect(result.isReliabilityOrFix).toBe(true);
      expect(result.classification).toBe(expectedClassification);
    },
  );

  test("honors explicit flags, category, and oneuptime:deploy-freeze-exempt body directive", () => {
    expect(
      isReliabilityOrFixPullRequest({
        title: "Update billing",
        isReliabilityFix: true,
      }),
    ).toBe(true);

    expect(
      isReliabilityOrFixPullRequest({
        title: "Update billing",
        category: PolicyActionCategory.ReliabilityFix,
      }),
    ).toBe(true);

    expect(
      classifyPullRequest({
        title: "Update billing",
        category: PolicyActionCategory.SecurityFix,
      }).classification,
    ).toBe("security_fix");

    expect(
      isReliabilityOrFixPullRequest({
        title: "Update billing",
        body: "Emergency mitigation.\n\noneuptime:deploy-freeze-exempt",
      }),
    ).toBe(true);
  });

  test.each([
    {
      title: "feat: add loyalty points checkout banner",
      branchName: "feat/loyalty-banner",
      labels: ["feature", "frontend"],
    },
    {
      title: "feat(checkout): add fixture loader for discount codes",
      branchName: "feature/add-fixture",
      labels: ["enhancement"],
    },
    {
      title: "feat: prefix user ids with tenant slug",
      branchName: "feat/prefix-ids",
      labels: [],
    },
    {
      title: "feat(dashboard): add reliability marketing showcase card",
      branchName: "feat/reliability-card",
      labels: ["ui"],
    },
    {
      title: "Refactor checkout controller layout",
      branchName: "oneuptime-ai/feat",
      labels: ["refactor"],
    },
    {
      title: "chore: bump eslint to v9",
      branchName: "chore/bump-eslint",
      labels: ["dependencies"],
    },
    {
      title: "docs: update API getting started guide",
      branchName: "docs/getting-started",
      labels: ["documentation"],
    },
  ])(
    "does NOT falsely exempt non-fix feature/standard PR: %p",
    (pr: { title: string; branchName: string; labels: Array<string> }) => {
      const result: PullRequestClassificationResult = classifyPullRequest(pr);

      expect(result.isReliabilityOrFix).toBe(false);
      expect(result.classification).toBe("feature_or_standard");
      expect(isReliabilityOrFixPullRequest(pr)).toBe(false);
    },
  );
});

describe("resolveSloFreezeCheckEnforcement", () => {
  test("defaults to none when no repo/PR opt-in is configured", () => {
    expect(resolveSloFreezeCheckEnforcement({})).toBe("none");
    expect(
      resolveSloFreezeCheckEnforcement({
        repositoryLabels: ["backend", "tier-1"],
        pullRequestLabels: ["feature"],
        pullRequestBody: "Standard feature PR.",
      }),
    ).toBe("none");
  });

  test("supports opt-in via repo labels, PR labels, PR body directive, and task context", () => {
    expect(
      resolveSloFreezeCheckEnforcement({
        repositoryLabels: ["enforce-slo-freeze"],
      }),
    ).toBe("action_required");

    expect(
      resolveSloFreezeCheckEnforcement({
        repositoryLabels: ["slo-deploy-freeze:failure"],
      }),
    ).toBe("failure");

    expect(
      resolveSloFreezeCheckEnforcement({
        pullRequestLabels: ["oneuptime:enforce-slo-freeze"],
      }),
    ).toBe("action_required");

    expect(
      resolveSloFreezeCheckEnforcement({
        pullRequestLabels: ["enforce-slo-freeze:failure"],
      }),
    ).toBe("failure");

    expect(
      resolveSloFreezeCheckEnforcement({
        pullRequestBody: "Checks enabled.\noneuptime:enforce-slo-freeze",
      }),
    ).toBe("action_required");

    expect(
      resolveSloFreezeCheckEnforcement({
        pullRequestBody: "oneuptime:enforce-slo-freeze=failure",
      }),
    ).toBe("failure");

    expect(
      resolveSloFreezeCheckEnforcement({
        taskContextEnforcement: true,
      }),
    ).toBe("action_required");

    expect(
      resolveSloFreezeCheckEnforcement({
        repositoryLabels: ["enforce-slo-freeze"],
        pullRequestLabels: ["enforce-slo-freeze:failure"],
      }),
    ).toBe("failure");
  });
});

describe("evaluateSloErrorBudgetState", () => {
  test("returns graceful no-op when no active SLOs exist (empty, disabled, or archived)", () => {
    const empty: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState([]);
    expect(empty.hasConfiguredSlos).toBe(false);
    expect(empty.evaluatedSloCount).toBe(0);
    expect(empty.deploymentsAllowed).toBe(true);
    expect(empty.isFrozen).toBe(false);
    expect(empty.tighteningMode).toBe("none");
    expect(empty.recommendedEffect).toBe(PolicyDecisionEffect.Allow);
    expect(empty.policyErrorBudgetFreeze).toBeUndefined();

    const inactive: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState([
      {
        id: SLO_AVAILABILITY_ID,
        name: "Archived Frozen SLO",
        isEnabled: true,
        isArchived: true,
        deploymentsAllowed: false,
      },
      {
        id: SLO_LATENCY_ID,
        name: "Disabled Frozen SLO",
        isEnabled: false,
        isArchived: false,
        deploymentsAllowed: false,
      },
    ]);
    expect(inactive.hasConfiguredSlos).toBe(false);
    expect(inactive.deploymentsAllowed).toBe(true);
    expect(inactive.policyErrorBudgetFreeze).toBeUndefined();
  });

  test("returns Allow and no policy freeze when all configured SLOs are healthy", () => {
    const evaluation: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState([
      {
        id: SLO_AVAILABILITY_ID,
        name: "Checkout Availability",
        deploymentsAllowed: true,
        sloStatus: SloStatus.Healthy,
        errorBudgetRemainingPercentage: 92.5,
        currentBurnRate: 0.4,
        serviceIds: [SERVICE_CHECKOUT_ID],
      },
    ]);

    expect(evaluation.hasConfiguredSlos).toBe(true);
    expect(evaluation.evaluatedSloCount).toBe(1);
    expect(evaluation.deploymentsAllowed).toBe(true);
    expect(evaluation.isFrozen).toBe(false);
    expect(evaluation.isBurnRateElevated).toBe(false);
    expect(evaluation.isBurnRateCritical).toBe(false);
    expect(evaluation.tighteningMode).toBe("none");
    expect(evaluation.recommendedEffect).toBe(PolicyDecisionEffect.Allow);
    expect(evaluation.policyErrorBudgetFreeze).toBeUndefined();
  });

  test("flags frozen SLO (deploymentsAllowed === false) with Deny and reliability exemption", () => {
    const evaluation: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState(
      [
        {
          id: SLO_AVAILABILITY_ID,
          name: "Checkout Availability 99.9%",
          deploymentsAllowed: false,
          deploymentsFrozenAt: "2026-12-07T14:30:00.000Z",
          currentErrorBudgetPolicyTierId: TIER_EXHAUSTED_ID,
          currentErrorBudgetPolicyTierName: "Budget exhausted",
          errorBudgetRemainingPercentage: -1.5,
          currentBurnRate: 8.2,
          sloStatus: SloStatus.BudgetExhausted,
          serviceIds: [SERVICE_CHECKOUT_ID],
        },
      ],
      [buildTierModel()],
    );

    expect(evaluation.hasConfiguredSlos).toBe(true);
    expect(evaluation.deploymentsAllowed).toBe(false);
    expect(evaluation.isFrozen).toBe(true);
    expect(evaluation.activePolicyTierName).toBe("Budget exhausted");
    expect(evaluation.highestBurnRate).toBe(8.2);
    expect(evaluation.tighteningMode).toBe("frozen");
    expect(evaluation.recommendedEffect).toBe(PolicyDecisionEffect.Deny);
    expect(evaluation.frozenSlos).toHaveLength(1);
    expect(evaluation.frozenSlos[0]?.frozenAt).toBe("2026-12-07T14:30:00.000Z");
    expect(evaluation.policyErrorBudgetFreeze).toMatchObject({
      isFrozen: true,
      deploymentsAllowed: false,
      tighteningMode: "frozen",
      effect: PolicyDecisionEffect.Deny,
      exemptReliabilityFixes: true,
      sloId: SLO_AVAILABILITY_ID.toString(),
      sloName: "Checkout Availability 99.9%",
      serviceId: SERVICE_CHECKOUT_ID.toString(),
      activeTierName: "Budget exhausted",
      highestBurnRate: 8.2,
    });
  });

  test("computes tier freeze when deploymentsAllowed is unset and budget falls into a freezing tier", () => {
    const evaluation: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState(
      [
        {
          id: SLO_AVAILABILITY_ID,
          name: "Checkout Availability",
          errorBudgetRemainingPercentage: "0",
          serviceIds: [SERVICE_CHECKOUT_ID],
        },
      ],
      [
        {
          id: TIER_EXHAUSTED_ID,
          serviceLevelObjectiveId: SLO_AVAILABILITY_ID,
          name: "Freeze Window",
          thresholdPercentage: "0",
          freezesDeployments: true,
          isEnabled: true,
        },
      ],
    );

    expect(evaluation.deploymentsAllowed).toBe(false);
    expect(evaluation.isFrozen).toBe(true);
    expect(evaluation.activePolicyTierName).toBe("Freeze Window");
    expect(evaluation.recommendedEffect).toBe(PolicyDecisionEffect.Deny);
  });

  test("escalates to RequireApproval during elevated burn-rate spike (6x) or firing alert burn rule", () => {
    const elevated: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState([
      {
        id: SLO_AVAILABILITY_ID,
        name: "Checkout Availability",
        deploymentsAllowed: true,
        sloStatus: SloStatus.AtRisk,
        errorBudgetRemainingPercentage: 40,
        currentBurnRate: SLO_HIGH_BURN_RATE_THRESHOLD + 0.5,
        serviceIds: [SERVICE_CHECKOUT_ID],
      },
    ]);

    expect(elevated.deploymentsAllowed).toBe(true);
    expect(elevated.isFrozen).toBe(false);
    expect(elevated.isBurnRateElevated).toBe(true);
    expect(elevated.isBurnRateCritical).toBe(false);
    expect(elevated.tighteningMode).toBe("elevated_burn");
    expect(elevated.recommendedEffect).toBe(
      PolicyDecisionEffect.RequireApproval,
    );
    expect(elevated.policyErrorBudgetFreeze?.effect).toBe(
      PolicyDecisionEffect.RequireApproval,
    );
    expect(elevated.policyErrorBudgetFreeze?.exemptReliabilityFixes).toBe(true);

    // Firing burn-rate rule with threshold < 14.4x also elevates to RequireApproval.
    const firingRuleEval: SloErrorBudgetEvaluation =
      evaluateSloErrorBudgetState(
        [
          {
            id: SLO_AVAILABILITY_ID,
            name: "Checkout Availability",
            deploymentsAllowed: true,
            sloStatus: SloStatus.Healthy,
            errorBudgetRemainingPercentage: 70,
            currentBurnRate: 3.1,
            serviceIds: [SERVICE_CHECKOUT_ID],
          },
        ],
        [],
        [
          buildBurnRateRuleModel({
            burnRateThreshold: 6,
            lastAlertCreatedAt: new Date("2026-12-07T14:50:00.000Z"),
          }),
        ],
      );

    expect(firingRuleEval.isBurnRateElevated).toBe(true);
    expect(firingRuleEval.tighteningMode).toBe("elevated_burn");
    expect(firingRuleEval.recommendedEffect).toBe(
      PolicyDecisionEffect.RequireApproval,
    );

    // Resolved burn-rate rule does NOT trigger tightening.
    const resolvedRuleEval: SloErrorBudgetEvaluation =
      evaluateSloErrorBudgetState(
        [
          {
            id: SLO_AVAILABILITY_ID,
            name: "Checkout Availability",
            deploymentsAllowed: true,
            sloStatus: SloStatus.Healthy,
            errorBudgetRemainingPercentage: 70,
            currentBurnRate: 1.0,
          },
        ],
        [],
        [
          buildBurnRateRuleModel({
            burnRateThreshold: 6,
            lastAlertCreatedAt: new Date("2026-12-07T14:00:00.000Z"),
            lastAlertResolvedAt: new Date("2026-12-07T14:30:00.000Z"),
          }),
        ],
      );

    expect(resolvedRuleEval.tighteningMode).toBe("none");
    expect(resolvedRuleEval.policyErrorBudgetFreeze).toBeUndefined();
  });

  test("escalates to RequireTwoPersonApproval during critical burn-rate spike (14.4x+)", () => {
    const critical: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState([
      {
        id: SLO_AVAILABILITY_ID,
        name: "Checkout Availability",
        deploymentsAllowed: true,
        sloStatus: SloStatus.AtRisk,
        errorBudgetRemainingPercentage: 30,
        currentBurnRate: SLO_CRITICAL_BURN_RATE_THRESHOLD + 1.6,
        serviceIds: [SERVICE_CHECKOUT_ID],
      },
    ]);

    expect(critical.deploymentsAllowed).toBe(true);
    expect(critical.isFrozen).toBe(false);
    expect(critical.isBurnRateElevated).toBe(true);
    expect(critical.isBurnRateCritical).toBe(true);
    expect(critical.tighteningMode).toBe("critical_burn");
    expect(critical.recommendedEffect).toBe(
      PolicyDecisionEffect.RequireTwoPersonApproval,
    );
    expect(critical.policyErrorBudgetFreeze).toMatchObject({
      isFrozen: true,
      deploymentsAllowed: true,
      tighteningMode: "critical_burn",
      effect: PolicyDecisionEffect.RequireTwoPersonApproval,
      exemptReliabilityFixes: true,
      highestBurnRate: 16,
    });
  });

  test("tightens non-freezing Reliability first tier (<= 25% threshold) to RequireApproval", () => {
    const evaluation: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState(
      [
        {
          id: SLO_AVAILABILITY_ID,
          name: "Checkout Availability",
          deploymentsAllowed: true,
          currentErrorBudgetPolicyTierId: TIER_RELIABILITY_FIRST_ID,
          currentErrorBudgetPolicyTierName: "Reliability first",
          errorBudgetRemainingPercentage: 18,
          currentBurnRate: 0.8,
          sloStatus: SloStatus.AtRisk,
          serviceIds: [SERVICE_CHECKOUT_ID],
        },
      ],
      [
        buildTierModel({
          id: TIER_RELIABILITY_FIRST_ID,
          _id: TIER_RELIABILITY_FIRST_ID.toString(),
          name: "Reliability first",
          thresholdPercentage: 25,
          freezesDeployments: false,
        }),
      ],
    );

    expect(evaluation.deploymentsAllowed).toBe(true);
    expect(evaluation.tighteningMode).toBe("caution_tier");
    expect(evaluation.recommendedEffect).toBe(
      PolicyDecisionEffect.RequireApproval,
    );
    expect(evaluation.activePolicyTierName).toBe("Reliability first");
  });
});

describe("SloBudgetPolicyCheck server readers (tenant-scoped & fail-safe)", () => {
  test("gracefully no-ops without querying Postgres when DB is disconnected", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);
    const sloFindSpy: SpyInstance<typeof ServiceLevelObjectiveService.findBy> =
      jest.spyOn(ServiceLevelObjectiveService, "findBy");

    const result: SloErrorBudgetCheckResult =
      await SloBudgetPolicyCheck.checkForServices(PROJECT_ID, [
        SERVICE_CHECKOUT_ID,
      ]);

    expect(sloFindSpy).not.toHaveBeenCalled();
    expect(result.hasConfiguredSlos).toBe(false);
    expect(result.deploymentsAllowed).toBe(true);
    expect(result.skippedBecauseDisconnected).toBe(true);
    expect(result.policyErrorBudgetFreeze).toBeUndefined();
  });

  test("queries linked service SLOs and monitor-linked SLOs strictly scoped to projectId", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

    const directSlo: ServiceLevelObjective = buildSloModel({
      id: SLO_AVAILABILITY_ID,
      _id: SLO_AVAILABILITY_ID.toString(),
      name: "Checkout Request Success",
      deploymentsAllowed: true,
      currentBurnRate: 1.2,
    });
    const monitorSlo: ServiceLevelObjective = buildSloModel({
      id: SLO_LATENCY_ID,
      _id: SLO_LATENCY_ID.toString(),
      name: "Checkout Uptime Monitor SLO",
      deploymentsAllowed: false,
      currentErrorBudgetPolicyTierName: "Budget exhausted",
      errorBudgetRemainingPercentage: 0,
      currentBurnRate: 10.5,
      services: [],
    });

    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_ID.toString();
    monitor.id = MONITOR_ID;

    const sloFindSpy: SpyInstance<typeof ServiceLevelObjectiveService.findBy> =
      jest
        .spyOn(ServiceLevelObjectiveService, "findBy")
        .mockResolvedValueOnce([directSlo] as never)
        .mockResolvedValueOnce([monitorSlo] as never);
    const monitorFindSpy: SpyInstance<typeof MonitorService.findBy> = jest
      .spyOn(MonitorService, "findBy")
      .mockResolvedValue([monitor] as never);
    const tierFindSpy: SpyInstance<
      typeof ServiceLevelObjectiveErrorBudgetPolicyTierService.findBy
    > = jest
      .spyOn(ServiceLevelObjectiveErrorBudgetPolicyTierService, "findBy")
      .mockResolvedValue([
        buildTierModel({ serviceLevelObjectiveId: SLO_LATENCY_ID }),
      ] as never);
    const burnFindSpy: SpyInstance<
      typeof ServiceLevelObjectiveBurnRateRuleService.findBy
    > = jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([] as never);

    const result: SloErrorBudgetCheckResult =
      await SloBudgetPolicyCheck.checkForServices(PROJECT_ID, [
        SERVICE_CHECKOUT_ID,
      ]);

    expect(result.hasConfiguredSlos).toBe(true);
    expect(result.evaluatedSloCount).toBe(2);
    expect(result.deploymentsAllowed).toBe(false);
    expect(result.isFrozen).toBe(true);
    expect(result.frozenSlos).toHaveLength(1);
    expect(result.frozenSlos[0]?.sloName).toBe("Checkout Uptime Monitor SLO");

    // Verify strict tenant scoping on EVERY DB query.
    expect(
      (
        sloFindSpy.mock.calls[0]![0] as { query: { projectId: ObjectID } }
      ).query.projectId.toString(),
    ).toBe(PROJECT_ID.toString());
    expect(
      (
        sloFindSpy.mock.calls[1]![0] as { query: { projectId: ObjectID } }
      ).query.projectId.toString(),
    ).toBe(PROJECT_ID.toString());
    expect(
      (
        monitorFindSpy.mock.calls[0]![0] as { query: { projectId: ObjectID } }
      ).query.projectId.toString(),
    ).toBe(PROJECT_ID.toString());
    expect(
      (
        tierFindSpy.mock.calls[0]![0] as { query: { projectId: ObjectID } }
      ).query.projectId.toString(),
    ).toBe(PROJECT_ID.toString());
    expect(
      (
        burnFindSpy.mock.calls[0]![0] as { query: { projectId: ObjectID } }
      ).query.projectId.toString(),
    ).toBe(PROJECT_ID.toString());
  });

  test("checkForRepository resolves repository services via ProductionReviewScope and checks linked SLOs", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(ProductionReviewScope, "get").mockResolvedValue({
      repository: null,
      services: [
        {
          id: SERVICE_CHECKOUT_ID.toString(),
          name: "checkout-api",
          method: "stack-trace",
          evidence: "",
          pathInRepository: null,
        },
      ],
      gap: null,
    });
    jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([
      buildSloModel({
        deploymentsAllowed: false,
        currentErrorBudgetPolicyTierName: "Budget exhausted",
      }),
    ] as never);
    jest.spyOn(MonitorService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(ServiceLevelObjectiveErrorBudgetPolicyTierService, "findBy")
      .mockResolvedValue([buildTierModel()] as never);
    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([] as never);

    const result: SloErrorBudgetCheckResult =
      await SloBudgetPolicyCheck.checkForRepository(PROJECT_ID, REPO_ID);

    expect(result.deploymentsAllowed).toBe(false);
    expect(result.isFrozen).toBe(true);
    expect(result.checkedServiceIds).toEqual([SERVICE_CHECKOUT_ID.toString()]);
  });

  test("fails safe and never blocks when Postgres query throws", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockRejectedValue(new Error("transient read timeout") as never);

    const result: SloErrorBudgetCheckResult =
      await SloBudgetPolicyCheck.checkForServices(PROJECT_ID, [
        SERVICE_CHECKOUT_ID,
      ]);

    expect(result.deploymentsAllowed).toBe(true);
    expect(result.isFrozen).toBe(false);
    expect(result.checkError).toContain("transient read timeout");
    expect(result.policyErrorBudgetFreeze).toBeUndefined();
  });
});

describe("PolicyGatewayService integration with live SLO error-budget policy tiers", () => {
  function stubHealthyLiveBaseContext(): void {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    const project: Project = new Project();
    project.id = PROJECT_ID;
    project.requireTwoApprovalsForRiskierFixes = false;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);
    jest
      .spyOn(ScheduledMaintenanceService, "findBy")
      .mockResolvedValue([] as never);
    // The states a maintenance event is over in (#12743): none to read here.
    jest
      .spyOn(
        ScheduledMaintenanceStateService,
        "getOverScheduledMaintenanceStateIds",
      )
      .mockResolvedValue([] as never);
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([] as never);
    jest.spyOn(MonitorService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(ServiceLevelObjectiveErrorBudgetPolicyTierService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([] as never);
  }

  test("blocks feature PRs when linked SLO has deploymentsAllowed=false, while exempting reliability fixes, reverts, and OneUptime AI fix branches", async () => {
    stubHealthyLiveBaseContext();
    jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([
      buildSloModel({
        deploymentsAllowed: false,
        currentErrorBudgetPolicyTierName: "Budget exhausted",
        errorBudgetRemainingPercentage: 0,
        currentBurnRate: 9.4,
      }),
    ] as never);

    // 1. Non-fix feature change is denied by SLO deploy freeze.
    const blockedFeature: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
          repository: "acme/checkout",
          branchName: "feat/new-loyalty-banner",
        },
        metadata: {
          pullRequestTitle: "feat: add loyalty banner to checkout",
        },
      });

    expect(blockedFeature.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(blockedFeature.decision.allowed).toBe(false);
    expect(
      blockedFeature.decision.reasons.map(
        (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
          return r.code;
        },
      ),
    ).toContain(PolicyDecisionReasonCode.ErrorBudgetFreeze);

    // 2. Auto-remediation / explicit ReliabilityFix is exempted and allowed.
    const allowedRemediation: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.AutoRemediation,
        action: "start_ai_command_remediation",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
        },
      });

    expect(allowedRemediation.decision.allowed).toBe(true);
    expect(
      allowedRemediation.decision.reasons.map(
        (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
          return r.code;
        },
      ),
    ).toContain(PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze);

    // 3. OneUptime AI fix branch (`oneuptime/*`) is automatically exempted.
    const allowedOneUptimeFix: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
          repository: "acme/checkout",
          branchName: "oneuptime/fix-null-card",
        },
        metadata: {
          pullRequestTitle: "fix(checkout): guard null card before charging",
        },
      });

    expect(allowedOneUptimeFix.decision.allowed).toBe(true);
    expect(
      allowedOneUptimeFix.decision.reasons.map(
        (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
          return r.code;
        },
      ),
    ).toContain(PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze);

    // 4. Revert PR is automatically exempted.
    const allowedRevert: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
          branchName: "oneuptime-revert-pr-42",
        },
        metadata: {
          pullRequestTitle: 'Revert "feat: loyalty banner"',
        },
      });

    expect(allowedRevert.decision.allowed).toBe(true);

    // Audit chain integrity holds across all four decisions.
    expect(
      PolicyGatewayService.verifyAuditChain(
        PolicyGatewayService.getRecentAuditRecords(PROJECT_ID),
      ),
    ).toEqual({ valid: true, verifiedCount: 4 });
  });

  test("tightens StandardWrite to RequireApproval on elevated burn (6x) and RequireTwoPersonApproval on critical burn (14.4x+)", async () => {
    stubHealthyLiveBaseContext();

    // Elevated burn (7x): StandardWrite feature change -> RequireApproval (1 approver).
    const sloSpy: SpyInstance<typeof ServiceLevelObjectiveService.findBy> = jest
      .spyOn(ServiceLevelObjectiveService, "findBy")
      .mockResolvedValue([
        buildSloModel({
          deploymentsAllowed: true,
          sloStatus: SloStatus.AtRisk,
          errorBudgetRemainingPercentage: 45,
          currentBurnRate: 7.0,
        }),
      ] as never);

    const elevatedDecision: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceIds: [SERVICE_CHECKOUT_ID.toString()],
          branchName: "feat/checkout-upsell",
        },
      });

    expect(elevatedDecision.decision.effect).toBe(
      PolicyDecisionEffect.RequireApproval,
    );
    expect(elevatedDecision.decision.requiredApprovals).toBe(1);
    expect(elevatedDecision.decision.allowed).toBe(false);

    // With 1 distinct human approver, elevated burn change is permitted.
    const approvedElevated: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        actorUserId: "user-author",
        approvedByUserIds: ["user-reviewer-1"],
        evaluatedAt: FIXED_TIME,
        target: {
          serviceIds: [SERVICE_CHECKOUT_ID.toString()],
          branchName: "feat/checkout-upsell",
        },
      });

    expect(approvedElevated.decision.allowed).toBe(true);

    // Critical burn (15.2x): StandardWrite feature change -> RequireTwoPersonApproval (2 distinct approvers).
    sloSpy.mockResolvedValue([
      buildSloModel({
        deploymentsAllowed: true,
        sloStatus: SloStatus.AtRisk,
        errorBudgetRemainingPercentage: 28,
        currentBurnRate: 15.2,
      }),
    ] as never);

    const criticalOneApprover: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        actorUserId: "user-author",
        approvedByUserIds: ["user-reviewer-1"],
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
          branchName: "feat/checkout-upsell",
        },
      });

    expect(criticalOneApprover.decision.effect).toBe(
      PolicyDecisionEffect.RequireTwoPersonApproval,
    );
    expect(criticalOneApprover.decision.requiredApprovals).toBe(2);
    expect(criticalOneApprover.decision.allowed).toBe(false);

    const criticalTwoApprovers: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        actorUserId: "user-author",
        approvedByUserIds: ["user-reviewer-1", "user-reviewer-2"],
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
          branchName: "feat/checkout-upsell",
        },
      });

    expect(criticalTwoApprovers.decision.allowed).toBe(true);
  });

  test("gracefully allows actions when a project/service has no SLOs configured and respects tenant isolation", async () => {
    stubHealthyLiveBaseContext();
    const sloFindSpy: SpyInstance<typeof ServiceLevelObjectiveService.findBy> =
      jest
        .spyOn(ServiceLevelObjectiveService, "findBy")
        .mockResolvedValue([] as never);

    const result: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: OTHER_PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "open_code_pull_request",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_BILLING_ID.toString(),
          branchName: "feat/billing-export",
        },
      });

    expect(result.decision.allowed).toBe(true);
    expect(result.decision.effect).toBe(PolicyDecisionEffect.Allow);
    expect(
      (
        sloFindSpy.mock.calls[0]![0] as { query: { projectId: ObjectID } }
      ).query.projectId.toString(),
    ).toBe(OTHER_PROJECT_ID.toString());
  });

  test("registerErrorBudgetFreezeProvider overrides the default SloBudgetPolicyCheck hook", async () => {
    stubHealthyLiveBaseContext();
    const sloFindSpy: SpyInstance<typeof ServiceLevelObjectiveService.findBy> =
      jest.spyOn(ServiceLevelObjectiveService, "findBy");

    PolicyGatewayService.registerErrorBudgetFreezeProvider(async () => {
      return {
        isFrozen: true,
        sloName: "Custom Override SLO",
        reason: "Custom test provider override.",
      };
    });

    const result: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: PROJECT_ID.toString(),
        plane: PolicyExecutionPlane.ProgressiveDelivery,
        action: "promote_release",
        riskTier: PolicyRiskTier.StandardWrite,
        evaluatedAt: FIXED_TIME,
        target: {
          serviceId: SERVICE_CHECKOUT_ID.toString(),
        },
      });

    expect(sloFindSpy).not.toHaveBeenCalled();
    expect(result.decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(result.decision.summary).toContain("Custom test provider override.");
  });
});
