import {
  PolicyActionCategory,
  PolicyActiveIncident,
  PolicyChangeFreezeWindow,
  PolicyDecisionEffect,
  PolicyDecisionReason,
  PolicyDecisionReasonCode,
  PolicyEvaluationDecision,
  PolicyEvaluationRequest,
  PolicyExecutionPlane,
  PolicyRiskTier,
  PolicyRule,
} from "../../../Types/Policy/PolicyGateway";
import PolicyGatewayEvaluator, {
  matchPolicyGlob,
  normalizePolicyFilePath,
} from "../../../Utils/Policy/PolicyGatewayEvaluator";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";
import { describe, expect, test } from "@jest/globals";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const FIXED_TIME: string = "2026-12-07T15:00:00.000Z";

function baseRequest(
  overrides: Partial<PolicyEvaluationRequest> = {},
): PolicyEvaluationRequest {
  return {
    projectId: PROJECT_ID,
    plane: PolicyExecutionPlane.CodeWrite,
    action: "commit_code_to_branch",
    riskTier: PolicyRiskTier.StandardWrite,
    evaluatedAt: FIXED_TIME,
    ...overrides,
  };
}

describe("matchPolicyGlob and normalizePolicyFilePath", () => {
  test("matches exact names, wildcards, single-char ?, and multi-segment **", () => {
    expect(matchPolicyGlob("main", "MAIN")).toBe(true);
    expect(matchPolicyGlob("release/*", "release/v1.2.3")).toBe(true);
    expect(matchPolicyGlob("release/*", "release/2026/q4")).toBe(true);
    expect(matchPolicyGlob("release/*", "feature/release")).toBe(false);
    expect(matchPolicyGlob("prod-?", "prod-1")).toBe(true);
    expect(matchPolicyGlob("prod-?", "prod-12")).toBe(false);
    expect(matchPolicyGlob("**/*.tf", "main.tf")).toBe(true);
    expect(matchPolicyGlob("**/*.tf", "infra/prod/main.tf")).toBe(true);
    expect(matchPolicyGlob("infra/**/main.tf", "infra/main.tf")).toBe(true);
    expect(matchPolicyGlob("infra/**/main.tf", "infra/a/b/main.tf")).toBe(true);
    expect(
      matchPolicyGlob(".github/workflows/*", ".github/workflows/ci.yml"),
    ).toBe(true);
    expect(matchPolicyGlob("terraform/*", "terraform/prod/vpc.tf")).toBe(true);
  });

  test("is ReDoS-safe on adversarial wildcard patterns", () => {
    const evilPattern: string = "*a*a*a*a*a*a*a*a*a*a*a*a*b";
    const evilInput: string = `${"a".repeat(500)}c`;

    const matched: FastestRun<boolean> = fastestRun({
      run: (): boolean => {
        return matchPolicyGlob(evilPattern, evilInput);
      },
      limitInMs: 100,
    });

    expect(matched.result).toBe(false);
    expect(matched.inMs).toBeLessThan(100);
  });

  test("normalizes repository paths and rejects traversal or null bytes", () => {
    expect(normalizePolicyFilePath("./src//billing\\charge.ts")).toEqual({
      normalized: "src/billing/charge.ts",
    });
    expect(normalizePolicyFilePath("/src/app.ts")).toEqual({
      normalized: "src/app.ts",
    });
    expect(normalizePolicyFilePath("../../etc/passwd").normalized).toBeNull();
    expect(
      normalizePolicyFilePath("src/../secrets.yaml").normalized,
    ).toBeNull();
    expect(normalizePolicyFilePath("src/app.ts\0.png").normalized).toBeNull();
    expect(normalizePolicyFilePath("").normalized).toBeNull();
  });
});

describe("PolicyGatewayEvaluator — risk tiers & deterministic defaults", () => {
  test("allows Read, LowRiskWrite, and StandardWrite on non-protected targets", () => {
    for (const riskTier of [
      PolicyRiskTier.Read,
      PolicyRiskTier.LowRiskWrite,
      PolicyRiskTier.StandardWrite,
    ]) {
      const decision: PolicyEvaluationDecision =
        PolicyGatewayEvaluator.evaluate(
          baseRequest({
            riskTier,
            target: {
              repository: "acme/checkout",
              branchName: "feature/fix-tax",
              defaultBranchName: "main",
              filePaths: ["src/billing/charge.ts"],
            },
          }),
        );

      expect(decision.effect).toBe(PolicyDecisionEffect.Allow);
      expect(decision.allowed).toBe(true);
      expect(decision.denied).toBe(false);
      expect(decision.requiresApproval).toBe(false);
      expect(decision.requiredApprovals).toBe(0);
      expect(decision.failClosed).toBe(false);
    }
  });

  test("always denies PolicyRiskTier.Denied even with approvers and an Allow rule", () => {
    const allowRule: PolicyRule = {
      id: "allow-all",
      effect: PolicyDecisionEffect.Allow,
      priority: 1,
      scope: { planes: [PolicyExecutionPlane.InfraAgent] },
    };

    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        plane: PolicyExecutionPlane.InfraAgent,
        action: "drop_cluster",
        riskTier: PolicyRiskTier.Denied,
        approvedByUserIds: ["alice", "bob"],
      }),
      { rules: [allowRule] },
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(decision.allowed).toBe(false);
    expect(decision.denied).toBe(true);
    expect(decision.requiredApprovals).toBe(0);
    expect(
      decision.reasons.map(
        (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
          return r.code;
        },
      ),
    ).toContain(PolicyDecisionReasonCode.DeniedRiskTier);
  });

  test("escalates HighRiskWrite to 1-person approval by default and 2-person approval when project requires it", () => {
    const singlePerson: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.InfraAgent,
          action: "scale_deployment_to_zero",
          riskTier: PolicyRiskTier.HighRiskWrite,
        }),
        { requireTwoApprovalsForRiskierFixes: false },
      );

    expect(singlePerson.effect).toBe(PolicyDecisionEffect.RequireApproval);
    expect(singlePerson.allowed).toBe(false);
    expect(singlePerson.requiresApproval).toBe(true);
    expect(singlePerson.requiredApprovals).toBe(1);
    expect(singlePerson.separationOfDuties.requireDistinctApprovers).toBe(
      false,
    );

    const twoPerson: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        plane: PolicyExecutionPlane.InfraAgent,
        action: "scale_deployment_to_zero",
        riskTier: PolicyRiskTier.HighRiskWrite,
      }),
      { requireTwoApprovalsForRiskierFixes: true },
    );

    expect(twoPerson.effect).toBe(
      PolicyDecisionEffect.RequireTwoPersonApproval,
    );
    expect(twoPerson.allowed).toBe(false);
    expect(twoPerson.requiresApproval).toBe(true);
    expect(twoPerson.requiredApprovals).toBe(2);
    expect(twoPerson.separationOfDuties.requireDistinctApprovers).toBe(true);
  });
});

describe("PolicyGatewayEvaluator — deny-overrides precedence", () => {
  test("Deny rule always overrides Allow, RequireApproval, and RequireTwoPersonApproval regardless of priority", () => {
    const rules: Array<PolicyRule> = [
      {
        id: "rule-allow-high-prio",
        effect: PolicyDecisionEffect.Allow,
        priority: 1,
        scope: { planes: [PolicyExecutionPlane.Workflow] },
      },
      {
        id: "rule-approve-mid-prio",
        effect: PolicyDecisionEffect.RequireApproval,
        priority: 10,
        scope: { planes: [PolicyExecutionPlane.Workflow] },
      },
      {
        id: "rule-two-person",
        effect: PolicyDecisionEffect.RequireTwoPersonApproval,
        priority: 20,
        scope: { planes: [PolicyExecutionPlane.Workflow] },
      },
      {
        id: "rule-deny-low-prio",
        effect: PolicyDecisionEffect.Deny,
        priority: 9999,
        reason: "External webhook mutations are prohibited.",
        scope: { planes: [PolicyExecutionPlane.Workflow] },
      },
    ];

    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        plane: PolicyExecutionPlane.Workflow,
        action: "workflow_execute",
        approvedByUserIds: ["alice", "bob"],
      }),
      { rules },
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(decision.allowed).toBe(false);
    expect(decision.denied).toBe(true);
    expect(decision.summary).toBe("External webhook mutations are prohibited.");
    expect(decision.matchedRuleIds).toEqual([
      "rule-allow-high-prio",
      "rule-approve-mid-prio",
      "rule-two-person",
      "rule-deny-low-prio",
    ]);
  });

  test("RequireTwoPersonApproval overrides RequireApproval and Allow, and disabled rules are ignored", () => {
    const rules: Array<PolicyRule> = [
      {
        id: "disabled-deny",
        enabled: false,
        effect: PolicyDecisionEffect.Deny,
        scope: { planes: [PolicyExecutionPlane.Runbook] },
      },
      {
        id: "allow-runbook",
        effect: PolicyDecisionEffect.Allow,
        priority: 1,
        scope: { planes: [PolicyExecutionPlane.Runbook] },
      },
      {
        id: "one-person-runbook",
        effect: PolicyDecisionEffect.RequireApproval,
        priority: 2,
        scope: { planes: [PolicyExecutionPlane.Runbook] },
      },
      {
        id: "two-person-runbook",
        effect: PolicyDecisionEffect.RequireTwoPersonApproval,
        priority: 3,
        scope: { planes: [PolicyExecutionPlane.Runbook] },
      },
    ];

    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        plane: PolicyExecutionPlane.Runbook,
        action: "execute_runbook",
      }),
      { rules },
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.RequireTwoPersonApproval);
    expect(decision.requiredApprovals).toBe(2);
    expect(decision.matchedRuleIds).toEqual([
      "allow-runbook",
      "one-person-runbook",
      "two-person-runbook",
    ]);
  });

  test("explicit Deny rule applies even to Read-tier operations", () => {
    const denyReadRule: PolicyRule = {
      id: "deny-secret-mcp-server",
      effect: PolicyDecisionEffect.Deny,
      reason: "Vault MCP server is blocked for this project.",
      scope: {
        planes: [PolicyExecutionPlane.ExternalMcp],
        mcpServerNames: ["vault-*"],
      },
    };

    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        plane: PolicyExecutionPlane.ExternalMcp,
        action: "mcp_read_secret",
        riskTier: PolicyRiskTier.Read,
        target: { mcpServerName: "vault-prod", mcpToolName: "read_kv" },
      }),
      { rules: [denyReadRule] },
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(decision.allowed).toBe(false);
    expect(decision.matchedRuleIds).toEqual(["deny-secret-mcp-server"]);
  });
});

describe("PolicyGatewayEvaluator — protected branches and sensitive paths", () => {
  test.each([
    ["main", undefined, false],
    ["MAIN", undefined, false],
    ["master", undefined, false],
    ["release", undefined, false],
    ["release/v2.4", undefined, false],
    ["release/2026/q4", undefined, false],
    ["production", undefined, false],
    ["trunk", "trunk", false],
    ["custom-locked", "main", true],
  ])(
    "denies direct writes to protected branch %s (default=%s, isProtected=%s)",
    (
      branchName: string,
      defaultBranchName: string | undefined,
      isBranchProtected: boolean,
    ) => {
      const decision: PolicyEvaluationDecision =
        PolicyGatewayEvaluator.evaluate(
          baseRequest({
            target: {
              repository: "acme/api",
              branchName,
              defaultBranchName,
              isBranchProtected,
              filePaths: ["src/index.ts"],
            },
            approvedByUserIds: ["alice", "bob"],
          }),
        );

      expect(decision.effect).toBe(PolicyDecisionEffect.Deny);
      expect(decision.allowed).toBe(false);
      expect(decision.effectiveRiskTier).toBe(PolicyRiskTier.Denied);
      expect(
        decision.reasons.some((r: PolicyDecisionReason): boolean => {
          return r.code === PolicyDecisionReasonCode.ProtectedBranch;
        }),
      ).toBe(true);
    },
  );

  test.each([
    ".github/workflows/deploy.yml",
    ".github/workflows/ci.yaml",
    ".gitlab-ci.yml",
    "terraform/main.tf",
    "terraform/modules/rds/cluster.tf",
    "infra/prod.tfvars",
    ".env",
    ".env.production",
    "services/api/.env.local",
    "secrets/db-credentials.yaml",
    "k8s/billing-secret.yaml",
    "certs/prod.pem",
    "keys/signing.key",
    "ops/kubeconfig",
  ])("flags sensitive path %s for two-person approval", (filePath: string) => {
    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        target: {
          repository: "acme/api",
          branchName: "oneuptime-ai/fix-1",
          defaultBranchName: "main",
          filePaths: ["src/normal.ts", filePath],
        },
        actorUserId: "alice",
        approvedByUserIds: ["alice"],
      }),
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.RequireTwoPersonApproval);
    expect(decision.effectiveRiskTier).toBe(PolicyRiskTier.HighRiskWrite);
    expect(decision.allowed).toBe(false);
    expect(decision.requiresApproval).toBe(true);
    expect(decision.requiredApprovals).toBe(2);
    expect(
      decision.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.SensitivePath;
      }),
    ).toBe(true);
  });

  test("allows sensitive path write when two distinct independent approvers approve", () => {
    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        target: {
          repository: "acme/api",
          branchName: "oneuptime-ai/fix-ci",
          defaultBranchName: "main",
          filePaths: [".github/workflows/ci.yml"],
        },
        actorUserId: "alice",
        approvedByUserIds: ["bob", "carol"],
      }),
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.RequireTwoPersonApproval);
    expect(decision.allowed).toBe(true);
    expect(decision.requiresApproval).toBe(false);
    expect(decision.separationOfDuties.isSatisfied).toBe(true);
    expect(decision.separationOfDuties.satisfiedApprovals).toBe(2);
  });
});

describe("PolicyGatewayEvaluator — protected namespaces and environments", () => {
  test("requires two-person approval for kube-system and other control-plane namespaces", () => {
    for (const namespace of ["kube-system", "kube-public", "kube-node-lease"]) {
      const decision: PolicyEvaluationDecision =
        PolicyGatewayEvaluator.evaluate(
          baseRequest({
            plane: PolicyExecutionPlane.InfraAgent,
            action: "kubectl_restart",
            riskTier: PolicyRiskTier.LowRiskWrite,
            target: { namespace },
          }),
        );

      expect(decision.effect).toBe(
        PolicyDecisionEffect.RequireTwoPersonApproval,
      );
      expect(decision.requiredApprovals).toBe(2);
      expect(decision.allowed).toBe(false);
      expect(
        decision.reasons.some((r: PolicyDecisionReason): boolean => {
          return r.code === PolicyDecisionReasonCode.ProtectedNamespace;
        }),
      ).toBe(true);
    }
  });

  test("escalates production namespace from 1-person to 2-person approval for HighRiskWrite or two-person project policy", () => {
    const standardInProd: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.InfraAgent,
          action: "kubectl_rollout_restart",
          riskTier: PolicyRiskTier.StandardWrite,
          target: { namespace: "production" },
        }),
        { requireTwoApprovalsForRiskierFixes: false },
      );

    expect(standardInProd.effect).toBe(PolicyDecisionEffect.RequireApproval);
    expect(standardInProd.requiredApprovals).toBe(1);

    const highRiskInProd: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.InfraAgent,
          action: "kubectl_scale_zero",
          riskTier: PolicyRiskTier.HighRiskWrite,
          target: { namespace: "production" },
        }),
        { requireTwoApprovalsForRiskierFixes: false },
      );

    expect(highRiskInProd.effect).toBe(
      PolicyDecisionEffect.RequireTwoPersonApproval,
    );
    expect(highRiskInProd.requiredApprovals).toBe(2);

    const stagingDecision: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.InfraAgent,
          action: "kubectl_rollout_restart",
          riskTier: PolicyRiskTier.StandardWrite,
          target: { namespace: "staging", environment: "staging" },
        }),
      );

    expect(stagingDecision.effect).toBe(PolicyDecisionEffect.Allow);
    expect(stagingDecision.allowed).toBe(true);
  });

  test("gates protected environments (production, prod-eu) with approval escalation", () => {
    const prodStandard: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.ProgressiveDelivery,
          action: "promote_canary",
          riskTier: PolicyRiskTier.StandardWrite,
          target: { environment: "production" },
        }),
      );

    expect(prodStandard.effect).toBe(PolicyDecisionEffect.RequireApproval);
    expect(
      prodStandard.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.ProtectedEnvironment;
      }),
    ).toBe(true);

    const prodWithTwoPerson: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.ProgressiveDelivery,
          action: "promote_canary",
          riskTier: PolicyRiskTier.StandardWrite,
          target: { environment: "prod-eu" },
        }),
        { requireTwoApprovalsForRiskierFixes: true },
      );

    expect(prodWithTwoPerson.effect).toBe(
      PolicyDecisionEffect.RequireTwoPersonApproval,
    );
    expect(prodWithTwoPerson.requiredApprovals).toBe(2);
  });
});

describe("PolicyGatewayEvaluator — change freezes, active incident freezes, and SLO error-budget hook", () => {
  const activeFreeze: PolicyChangeFreezeWindow = {
    id: "freeze-black-friday",
    name: "Peak Traffic Freeze",
    startsAt: "2026-12-07T12:00:00.000Z",
    endsAt: "2026-12-07T18:00:00.000Z",
    source: "CustomFreeze",
  };

  test("blocks non-reliability writes during an active change-freeze window", () => {
    const decision: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        category: PolicyActionCategory.FeatureChange,
        evaluatedAt: "2026-12-07T15:00:00.000Z",
      }),
      { changeFreezeWindows: [activeFreeze] },
    );

    expect(decision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(decision.allowed).toBe(false);
    expect(
      decision.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.ChangeFreezeActive;
      }),
    ).toBe(true);
  });

  test("allows writes outside the change-freeze window time bounds", () => {
    const beforeFreeze: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({ evaluatedAt: "2026-12-07T11:59:59.000Z" }),
        { changeFreezeWindows: [activeFreeze] },
      );
    const afterFreeze: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({ evaluatedAt: "2026-12-07T18:00:01.000Z" }),
        { changeFreezeWindows: [activeFreeze] },
      );

    expect(beforeFreeze.allowed).toBe(true);
    expect(afterFreeze.allowed).toBe(true);
  });

  test("exempts reliability fixes during change freeze by default, and blocks when exemption is disabled", () => {
    const exempted: PolicyEvaluationDecision = PolicyGatewayEvaluator.evaluate(
      baseRequest({
        plane: PolicyExecutionPlane.AutoRemediation,
        action: "auto_execute_runbook",
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
      }),
      { changeFreezeWindows: [activeFreeze] },
    );

    expect(exempted.effect).toBe(PolicyDecisionEffect.Allow);
    expect(exempted.allowed).toBe(true);
    expect(
      exempted.reasons.some((r: PolicyDecisionReason): boolean => {
        return (
          r.code === PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze
        );
      }),
    ).toBe(true);

    const strictFreeze: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.AutoRemediation,
          action: "auto_execute_runbook",
          isReliabilityFix: true,
        }),
        {
          changeFreezeWindows: [
            { ...activeFreeze, exemptReliabilityFixes: false },
          ],
        },
      );

    expect(strictFreeze.effect).toBe(PolicyDecisionEffect.Deny);
    expect(strictFreeze.allowed).toBe(false);
  });

  test("honors scoped freeze windows (environment / repository / plane)", () => {
    const scopedFreeze: PolicyChangeFreezeWindow = {
      ...activeFreeze,
      repositories: ["acme/billing"],
      planes: [PolicyExecutionPlane.CodeWrite],
    };

    const blockedBilling: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          target: { repository: "acme/billing", branchName: "feat/x" },
        }),
        { changeFreezeWindows: [scopedFreeze] },
      );
    const allowedDocs: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          target: { repository: "acme/docs", branchName: "feat/x" },
        }),
        { changeFreezeWindows: [scopedFreeze] },
      );

    expect(blockedBilling.allowed).toBe(false);
    expect(allowedDocs.allowed).toBe(true);
  });

  test("blocks non-reliability changes during active critical incident freeze and exempts reliability fixes", () => {
    const criticalIncident: PolicyActiveIncident = {
      id: "inc-999",
      title: "Checkout API 500 outage",
      severityName: "Critical",
      isCritical: true,
      serviceIds: ["svc-checkout"],
    };

    const blockedFeature: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          category: PolicyActionCategory.FeatureChange,
          target: { serviceId: "svc-checkout" },
        }),
        { activeIncidents: [criticalIncident] },
      );

    expect(blockedFeature.effect).toBe(PolicyDecisionEffect.Deny);
    expect(blockedFeature.allowed).toBe(false);
    expect(
      blockedFeature.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.ActiveIncidentFreeze;
      }),
    ).toBe(true);

    const allowedOtherService: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          category: PolicyActionCategory.FeatureChange,
          target: { serviceId: "svc-marketing" },
        }),
        { activeIncidents: [criticalIncident] },
      );

    expect(allowedOtherService.allowed).toBe(true);

    const exemptedFix: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          category: PolicyActionCategory.ReliabilityFix,
          isReliabilityFix: true,
          target: { serviceId: "svc-checkout" },
        }),
        { activeIncidents: [criticalIncident] },
      );

    expect(exemptedFix.allowed).toBe(true);
    expect(
      exemptedFix.reasons.some((r: PolicyDecisionReason): boolean => {
        return (
          r.code === PolicyDecisionReasonCode.ReliabilityFixExemptedFromFreeze
        );
      }),
    ).toBe(true);

    const nonCriticalIgnored: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({ category: PolicyActionCategory.FeatureChange }),
        {
          activeIncidents: [
            { id: "inc-minor", title: "Minor typo", isCritical: false },
          ],
        },
      );

    expect(nonCriticalIgnored.allowed).toBe(true);
  });

  test("enforces extensible SLO error-budget freeze hook (P4.6) with reliability exemption", () => {
    const frozenFeature: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.ProgressiveDelivery,
          action: "rollout_start",
          category: PolicyActionCategory.Deployment,
          target: { serviceId: "svc-payments" },
        }),
        {
          errorBudgetFreeze: {
            isFrozen: true,
            sloId: "slo-1",
            sloName: "Payments Availability 99.9%",
            serviceId: "svc-payments",
          },
        },
      );

    expect(frozenFeature.effect).toBe(PolicyDecisionEffect.Deny);
    expect(frozenFeature.allowed).toBe(false);
    expect(
      frozenFeature.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.ErrorBudgetFreeze;
      }),
    ).toBe(true);

    const reliabilityRollback: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          plane: PolicyExecutionPlane.ProgressiveDelivery,
          action: "rollback_canary",
          category: PolicyActionCategory.ReliabilityFix,
          isReliabilityFix: true,
          target: { serviceId: "svc-payments" },
        }),
        {
          errorBudgetFreeze: {
            isFrozen: true,
            sloId: "slo-1",
            sloName: "Payments Availability 99.9%",
            serviceId: "svc-payments",
          },
        },
      );

    expect(reliabilityRollback.allowed).toBe(true);
  });
});

describe("PolicyGatewayEvaluator — separation of duties and approval tracking", () => {
  test("rejects duplicate same-user approvals and requester self-approval on two-person gates", () => {
    const duplicateApprovers: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          riskTier: PolicyRiskTier.HighRiskWrite,
          approvedByUserIds: ["alice", "ALICE", " alice "],
        }),
        { requireTwoApprovalsForRiskierFixes: true },
      );

    expect(duplicateApprovers.allowed).toBe(false);
    expect(duplicateApprovers.separationOfDuties.satisfiedApprovals).toBe(1);
    expect(
      duplicateApprovers.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.SeparationOfDutiesViolation;
      }),
    ).toBe(true);

    const selfApproved: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          riskTier: PolicyRiskTier.HighRiskWrite,
          actorUserId: "alice",
          approvedByUserIds: ["alice", "bob"],
        }),
        { requireTwoApprovalsForRiskierFixes: true },
      );

    expect(selfApproved.allowed).toBe(false);
    expect(selfApproved.separationOfDuties.disallowRequesterSelfApproval).toBe(
      true,
    );
    expect(selfApproved.separationOfDuties.eligibleApproverUserIds).toEqual([
      "bob",
    ]);
    expect(selfApproved.separationOfDuties.satisfiedApprovals).toBe(1);
    expect(
      selfApproved.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.SeparationOfDutiesViolation;
      }),
    ).toBe(true);

    const twoIndependent: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          riskTier: PolicyRiskTier.HighRiskWrite,
          actorUserId: "alice",
          approvedByUserIds: ["bob", "carol"],
        }),
        { requireTwoApprovalsForRiskierFixes: true },
      );

    expect(twoIndependent.allowed).toBe(true);
    expect(twoIndependent.requiresApproval).toBe(false);
    expect(twoIndependent.separationOfDuties.isSatisfied).toBe(true);
    expect(twoIndependent.separationOfDuties.satisfiedApprovals).toBe(2);
  });

  test("allows single-person approval to satisfy RequireApproval unless self-approval is disallowed", () => {
    const allowedSelf: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          riskTier: PolicyRiskTier.HighRiskWrite,
          actorUserId: "alice",
          approvedByUserIds: ["alice"],
        }),
        { requireTwoApprovalsForRiskierFixes: false },
      );

    expect(allowedSelf.allowed).toBe(true);

    const disallowedSelf: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(
        baseRequest({
          riskTier: PolicyRiskTier.HighRiskWrite,
          actorUserId: "alice",
          approvedByUserIds: ["alice"],
        }),
        {
          requireTwoApprovalsForRiskierFixes: false,
          safety: { disallowRequesterSelfApproval: true },
        },
      );

    expect(disallowedSelf.allowed).toBe(false);
    expect(
      disallowedSelf.reasons.some((r: PolicyDecisionReason): boolean => {
        return r.code === PolicyDecisionReasonCode.SeparationOfDutiesViolation;
      }),
    ).toBe(true);
  });
});

describe("PolicyGatewayEvaluator — fail-closed validation on malformed requests and rules", () => {
  test("fails closed on malformed request fields and path traversal", () => {
    const malformedCases: Array<unknown> = [
      null,
      {},
      baseRequest({ projectId: "" }),
      baseRequest({ action: "   " }),
      baseRequest({ plane: "UnknownPlane" as PolicyExecutionPlane }),
      baseRequest({ riskTier: "SuperAdmin" as PolicyRiskTier }),
      baseRequest({ evaluatedAt: "not-a-timestamp" }),
      baseRequest({ target: { filePaths: ["../../etc/shadow"] } }),
      baseRequest({ target: { filePaths: ["ok.ts", "bad\0file.ts"] } }),
    ];

    for (const candidate of malformedCases) {
      const decision: PolicyEvaluationDecision =
        PolicyGatewayEvaluator.evaluate(candidate as PolicyEvaluationRequest);

      expect(decision.effect).toBe(PolicyDecisionEffect.Deny);
      expect(decision.allowed).toBe(false);
      expect(decision.denied).toBe(true);
      expect(decision.failClosed).toBe(true);
      expect(decision.reasons[0]?.code).toBe(
        PolicyDecisionReasonCode.MalformedRequest,
      );
    }
  });

  test("fails closed on malformed policy rules or malformed change-freeze windows", () => {
    const malformedRuleDecision: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(baseRequest(), {
        rules: [
          {
            id: "broken-rule",
            effect: "InvalidEffect" as PolicyDecisionEffect,
            scope: {},
          },
        ],
      });

    expect(malformedRuleDecision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(malformedRuleDecision.failClosed).toBe(true);
    expect(malformedRuleDecision.matchedRuleIds).toEqual(["broken-rule"]);
    expect(malformedRuleDecision.reasons[0]?.code).toBe(
      PolicyDecisionReasonCode.MalformedRule,
    );

    const missingScopeDecision: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(baseRequest(), {
        rules: [
          {
            id: "missing-scope",
            effect: PolicyDecisionEffect.Allow,
            scope: null as unknown as PolicyRule["scope"],
          },
        ],
      });

    expect(missingScopeDecision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(missingScopeDecision.failClosed).toBe(true);

    const badWindowDecision: PolicyEvaluationDecision =
      PolicyGatewayEvaluator.evaluate(baseRequest(), {
        changeFreezeWindows: [
          {
            id: "bad-window",
            name: "Reversed",
            startsAt: "2026-12-08T00:00:00.000Z",
            endsAt: "2026-12-07T00:00:00.000Z",
          },
        ],
      });

    expect(badWindowDecision.effect).toBe(PolicyDecisionEffect.Deny);
    expect(badWindowDecision.failClosed).toBe(true);
    expect(badWindowDecision.reasons[0]?.code).toBe(
      PolicyDecisionReasonCode.MalformedRule,
    );
  });
});
