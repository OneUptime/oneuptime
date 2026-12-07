import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { KubectlCommandTier } from "../../../../../Types/Kubernetes/KubernetesClusterAiAccess";
import ObjectID from "../../../../../Types/ObjectID";
import {
  PolicyDecisionEffect,
  PolicyDecisionReason,
  PolicyDecisionReasonCode,
  PolicyExecutionPlane,
} from "../../../../../Types/Policy/PolicyGateway";
import {
  CanaryGateDecision,
  CanaryGateEvaluationInput,
  CanaryGateInsufficientDataPolicy,
  CanaryGateMarginalPolicy,
  CanaryGateResponse,
  KubectlCommandSpec,
  ProgressiveDeliveryAction,
  ProgressiveDeliveryActionRequest,
  ProgressiveDeliveryActionResult,
  ProgressiveDeliveryProvider,
  formatCanaryGateResponse,
  parseArgoRolloutsWebhookPayload,
  parseFlaggerWebhookPayload,
} from "../../../../../Types/Release/ProgressiveDelivery";
import { CanaryVerdict } from "../../../../../Utils/Release/CanaryAnalyzer";
import PolicyGatewayService, {
  PolicyAuditChainVerification,
} from "../../../../../Server/Utils/Policy/PolicyGatewayService";
import {
  CanaryEvaluationRequest,
  CanaryExceptionCohortSnapshot,
  CanaryMetricCohortSnapshot,
  CanarySpanCohortSnapshot,
  CanaryTelemetryReader,
} from "../../../../../Server/Utils/Release/CanaryEvaluationService";
import ArgoRolloutsAdapter, {
  ARGO_ROLLOUTS_RESOURCE_KIND,
  ArgoRolloutsCommandExecutor,
} from "../../../../../Server/Utils/Release/ProgressiveDelivery/ArgoRolloutsAdapter";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const FIXED_TIME: string = "2026-12-07T15:00:00.000Z";
const WINDOW_START: Date = new Date("2026-12-07T14:45:00.000Z");
const WINDOW_END: Date = new Date("2026-12-07T15:00:00.000Z");

function buildSeries(
  base: number,
  count: number,
  step: number = 0.2,
): Array<number> {
  const out: Array<number> = [];
  for (let i: number = 0; i < count; i++) {
    out.push(base + ((i % 5) - 2) * step);
  }
  return out;
}

function createStubTelemetryReader(data: {
  span?: Partial<CanarySpanCohortSnapshot> | undefined;
  exception?: Partial<CanaryExceptionCohortSnapshot> | undefined;
  metric?: Partial<CanaryMetricCohortSnapshot> | undefined;
}): CanaryTelemetryReader {
  const spanSnapshot: CanarySpanCohortSnapshot = {
    baselineTotalSpans: 2000,
    baselineErrorSpans: 10,
    canaryTotalSpans: 2000,
    canaryErrorSpans: 10,
    baselineP50Ms: buildSeries(25, 20),
    canaryP50Ms: buildSeries(25, 20),
    baselineP95Ms: buildSeries(60, 20),
    canaryP95Ms: buildSeries(60, 20),
    baselineP99Ms: buildSeries(110, 20),
    canaryP99Ms: buildSeries(110, 20),
    ...(data.span || {}),
  };

  const exceptionSnapshot: CanaryExceptionCohortSnapshot = {
    baselineExceptionCount: 5,
    canaryExceptionCount: 5,
    ...(data.exception || {}),
  };

  const metricSnapshot: CanaryMetricCohortSnapshot = {
    baselineValues: buildSeries(0.4, 20, 0.01),
    canaryValues: buildSeries(0.4, 20, 0.01),
    ...(data.metric || {}),
  };

  return {
    readSpanCohortTelemetry: async (): Promise<CanarySpanCohortSnapshot> => {
      return spanSnapshot;
    },
    readExceptionCohortTelemetry:
      async (): Promise<CanaryExceptionCohortSnapshot> => {
        return exceptionSnapshot;
      },
    readMetricCohortTelemetry:
      async (): Promise<CanaryMetricCohortSnapshot> => {
        return metricSnapshot;
      },
  };
}

function baseActionRequest(
  overrides: Partial<ProgressiveDeliveryActionRequest> = {},
): ProgressiveDeliveryActionRequest {
  return {
    projectId: PROJECT_ID.toString(),
    provider: ProgressiveDeliveryProvider.ArgoRollouts,
    action: ProgressiveDeliveryAction.Promote,
    target: {
      resourceName: "checkout-api",
      namespace: "staging",
      environment: "staging",
      serviceId: SERVICE_ID.toString(),
    },
    evaluatedAt: FIXED_TIME,
    ...overrides,
  };
}

describe("ArgoRolloutsAdapter — RFC-1123 validation & CRD patch command builder", () => {
  test("accepts valid RFC-1123 labels including single-character and 63-character names", () => {
    expect(ArgoRolloutsAdapter.validateKubernetesName("a", "name")).toBe("a");
    expect(
      ArgoRolloutsAdapter.validateKubernetesName("checkout-api-v2", "name"),
    ).toBe("checkout-api-v2");
    const maxLen: string = `a${"b".repeat(61)}9`;
    expect(maxLen.length).toBe(63);
    expect(ArgoRolloutsAdapter.validateKubernetesName(maxLen, "name")).toBe(
      maxLen,
    );
  });

  test("rejects shell metacharacters, path traversal, flag injection, uppercase, whitespace, and oversized labels", () => {
    const invalidNames: Array<string> = [
      "",
      " ",
      "checkout;rm -rf /",
      "checkout|id",
      "checkout&&whoami",
      "checkout$(cat /etc/passwd)",
      "checkout`id`",
      "checkout\n;id",
      "../kube-system",
      "staging/checkout",
      "--all-namespaces",
      "-n",
      "CheckoutApi",
      "-leading-hyphen",
      "trailing-hyphen-",
      "checkout api",
      "checkout\0name",
      "a".repeat(64),
    ];

    for (const candidate of invalidNames) {
      expect(() => {
        ArgoRolloutsAdapter.validateKubernetesName(candidate, "rolloutName");
      }).toThrow(BadDataException);
    }
  });

  test("builds KubectlPolicy-validated patch commands for Promote, Promote --full, Pause, and Abort", () => {
    const promoteStep: KubectlCommandSpec =
      ArgoRolloutsAdapter.buildRolloutPatchCommand({
        rolloutName: "checkout-api",
        namespace: "staging",
        action: ProgressiveDeliveryAction.Promote,
      });

    expect(promoteStep.binary).toBe("kubectl");
    expect(promoteStep.resourceKind).toBe(ARGO_ROLLOUTS_RESOURCE_KIND);
    expect(promoteStep.resourceName).toBe("checkout-api");
    expect(promoteStep.namespace).toBe("staging");
    expect(promoteStep.kubectlPolicyTier).toBe(KubectlCommandTier.RiskyWrite);
    expect(promoteStep.patchBody).toEqual({
      spec: { paused: false },
      status: { pauseConditions: null, controllerPause: false },
    });
    expect(promoteStep.args).toEqual([
      "patch",
      "rollouts.argoproj.io/checkout-api",
      "-n",
      "staging",
      "--type=merge",
      "-p",
      JSON.stringify(promoteStep.patchBody),
    ]);

    const promoteFull: KubectlCommandSpec =
      ArgoRolloutsAdapter.buildRolloutPatchCommand({
        rolloutName: "checkout-api",
        namespace: "staging",
        action: ProgressiveDeliveryAction.Promote,
        promoteFull: true,
      });
    expect(promoteFull.patchBody).toEqual({
      spec: { paused: false },
      status: {
        pauseConditions: null,
        controllerPause: false,
        promoteFull: true,
      },
    });

    const pauseCmd: KubectlCommandSpec =
      ArgoRolloutsAdapter.buildRolloutPatchCommand({
        rolloutName: "checkout-api",
        namespace: "staging",
        action: ProgressiveDeliveryAction.Pause,
      });
    expect(pauseCmd.patchBody).toEqual({ spec: { paused: true } });

    const abortCmd: KubectlCommandSpec =
      ArgoRolloutsAdapter.buildRolloutPatchCommand({
        rolloutName: "checkout-api",
        namespace: "staging",
        action: ProgressiveDeliveryAction.Abort,
      });
    expect(abortCmd.patchBody).toEqual({
      status: { abort: true, pauseConditions: null },
    });
  });

  test("rejects unsupported feature-flag actions on ArgoRolloutsAdapter", async () => {
    const adapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter();
    await expect(
      adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.KillFlag,
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });
});

describe("ArgoRolloutsAdapter — PolicyGatewayService enforcement & execution", () => {
  beforeEach(() => {
    PolicyGatewayService.resetForTests();
  });

  afterEach(() => {
    PolicyGatewayService.resetForTests();
    jest.restoreAllMocks();
  });

  test("denies control-plane namespaces (kube-system, kube-public, kube-node-lease) via PolicyGatewayService even with approvers", async () => {
    const executor: Mock<ArgoRolloutsCommandExecutor> =
      jest.fn<ArgoRolloutsCommandExecutor>(async (): Promise<void> => {});
    const adapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter({
      commandExecutor: executor,
    });

    for (const ns of ["kube-system", "kube-public", "kube-node-lease"]) {
      const result: ProgressiveDeliveryActionResult =
        await adapter.executeAction(
          baseActionRequest({
            action: ProgressiveDeliveryAction.Abort,
            target: { resourceName: "core-dns", namespace: ns },
            actorUserId: "user-1",
            approvedByUserIds: ["approver-a", "approver-b"],
          }),
        );

      expect(result.success).toBe(false);
      expect(result.executed).toBe(false);
      expect(result.status).toBe("denied");
      expect(result.policyDecision?.effect).toBe(PolicyDecisionEffect.Deny);
      expect(
        result.policyDecision?.reasons.map(
          (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
            return r.code;
          },
        ),
      ).toEqual(
        expect.arrayContaining([
          PolicyDecisionReasonCode.DeniedRiskTier,
          PolicyDecisionReasonCode.ProtectedNamespace,
        ]),
      );
      expect(result.policyAuditRecordId).toBeTruthy();
    }

    expect(executor).not.toHaveBeenCalled();

    const auditChain: PolicyAuditChainVerification =
      PolicyGatewayService.verifyAuditChain(
        PolicyGatewayService.getRecentAuditRecords(PROJECT_ID),
      );
    expect(auditChain.valid).toBe(true);
    expect(auditChain.verifiedCount).toBe(3);
  });

  test("requires approval for protected production namespace and executes once approved (enforcing separation of duties for promoteFull)", async () => {
    const executor: Mock<ArgoRolloutsCommandExecutor> =
      jest.fn<ArgoRolloutsCommandExecutor>(async (): Promise<void> => {});
    const adapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter({
      commandExecutor: executor,
    });

    const unapproved: ProgressiveDeliveryActionResult =
      await adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.Promote,
          target: {
            resourceName: "checkout-api",
            namespace: "production",
            environment: "production",
          },
          actorUserId: "deployer-1",
        }),
      );

    expect(unapproved.success).toBe(false);
    expect(unapproved.executed).toBe(false);
    expect(unapproved.status).toBe("requires_approval");
    expect(unapproved.policyDecision?.effect).toBe(
      PolicyDecisionEffect.RequireApproval,
    );
    expect(executor).not.toHaveBeenCalled();

    // promoteFull in production escalates to HighRiskWrite -> 2-person approval; self-approval is rejected.
    const selfApprovedFull: ProgressiveDeliveryActionResult =
      await adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.Promote,
          promoteFull: true,
          target: {
            resourceName: "checkout-api",
            namespace: "production",
            environment: "production",
          },
          actorUserId: "deployer-1",
          approvedByUserIds: ["deployer-1", "reviewer-1"],
        }),
      );

    expect(selfApprovedFull.success).toBe(false);
    expect(selfApprovedFull.status).toBe("requires_approval");
    expect(selfApprovedFull.policyDecision?.requiredApprovals).toBe(2);
    expect(executor).not.toHaveBeenCalled();

    // Two distinct non-requester approvers satisfy two-person approval.
    const approvedFull: ProgressiveDeliveryActionResult =
      await adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.Promote,
          promoteFull: true,
          target: {
            resourceName: "checkout-api",
            namespace: "production",
            environment: "production",
          },
          actorUserId: "deployer-1",
          approvedByUserIds: ["reviewer-1", "reviewer-2"],
        }),
      );

    expect(approvedFull.success).toBe(true);
    expect(approvedFull.executed).toBe(true);
    expect(approvedFull.status).toBe("executed");
    expect(executor).toHaveBeenCalledTimes(1);
  });

  test("blocks Promote during active change freeze & SLO error-budget freeze, but exempts emergency Abort and Pause", async () => {
    const executor: Mock<ArgoRolloutsCommandExecutor> =
      jest.fn<ArgoRolloutsCommandExecutor>(async (): Promise<void> => {});
    const adapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter({
      commandExecutor: executor,
    });

    PolicyGatewayService.setProjectFreezeWindows(PROJECT_ID, [
      {
        id: "freeze-1",
        name: "Black Friday Freeze",
        startsAt: "2026-12-07T12:00:00.000Z",
        endsAt: "2026-12-07T18:00:00.000Z",
        source: "CustomFreeze",
        planes: [PolicyExecutionPlane.ProgressiveDelivery],
      },
    ]);

    const blockedPromote: ProgressiveDeliveryActionResult =
      await adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.Promote,
        }),
      );
    expect(blockedPromote.success).toBe(false);
    expect(blockedPromote.status).toBe("denied");
    expect(executor).not.toHaveBeenCalled();

    const allowedAbort: ProgressiveDeliveryActionResult =
      await adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.Abort,
        }),
      );
    expect(allowedAbort.success).toBe(true);
    expect(allowedAbort.executed).toBe(true);
    expect(allowedAbort.status).toBe("executed");
    expect(executor).toHaveBeenCalledTimes(1);

    const allowedPause: ProgressiveDeliveryActionResult =
      await adapter.executeAction(
        baseActionRequest({
          action: ProgressiveDeliveryAction.Pause,
        }),
      );
    expect(allowedPause.success).toBe(true);
    expect(allowedPause.executed).toBe(true);
    expect(executor).toHaveBeenCalledTimes(2);
  });

  test("supports dryRun without invoking commandExecutor and fails closed if executor is missing or throws", async () => {
    const executor: Mock<ArgoRolloutsCommandExecutor> =
      jest.fn<ArgoRolloutsCommandExecutor>(async (): Promise<void> => {});
    const dryAdapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter({
      commandExecutor: executor,
    });

    const dryResult: ProgressiveDeliveryActionResult =
      await dryAdapter.executeAction(baseActionRequest({ dryRun: true }));
    expect(dryResult.success).toBe(true);
    expect(dryResult.executed).toBe(false);
    expect(dryResult.dryRun).toBe(true);
    expect(dryResult.status).toBe("dry_run");
    expect(dryResult.commandPlan?.displayCommand).toContain(
      "rollouts.argoproj.io/checkout-api",
    );
    expect(executor).not.toHaveBeenCalled();

    const noExecutorAdapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter();
    const missingExecResult: ProgressiveDeliveryActionResult =
      await noExecutorAdapter.executeAction(baseActionRequest());
    expect(missingExecResult.success).toBe(false);
    expect(missingExecResult.executed).toBe(false);
    expect(missingExecResult.status).toBe("failed");
    expect(missingExecResult.error).toContain("No Kubernetes command executor");

    const dummyToken: string = ["kube", "secret", "tok", "884422"].join("_");
    const failingAdapter: ArgoRolloutsAdapter = new ArgoRolloutsAdapter({
      commandExecutor: async (): Promise<void> => {
        throw new Error(`cluster rejected Authorization: Bearer ${dummyToken}`);
      },
    });
    const failedResult: ProgressiveDeliveryActionResult =
      await failingAdapter.executeAction(baseActionRequest());
    expect(failedResult.success).toBe(false);
    expect(failedResult.status).toBe("failed");
    expect(failedResult.error).not.toContain(dummyToken);
  });
});

describe("ArgoRolloutsAdapter — CanaryEvaluationService & Argo/Flagger webhook contracts", () => {
  const baseEvalRequest: CanaryEvaluationRequest =
    ArgoRolloutsAdapter.buildEvaluationRequest({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      baselineVersion: "1.0.0",
      canaryVersion: "1.1.0",
      startTime: WINDOW_START,
      endTime: WINDOW_END,
    });

  test("maps Pass verdict to promote / HTTP 200 across Argo Rollouts and Flagger contracts", async () => {
    const { gate, webMetric } =
      await ArgoRolloutsAdapter.evaluateArgoRolloutsWebMetric(
        {
          evaluationRequest: baseEvalRequest,
          rolloutName: "checkout-rollout",
          namespace: "prod",
          phase: "confirm-rollout",
          evaluatedAt: WINDOW_END,
        },
        {
          telemetryReader: createStubTelemetryReader({}),
        },
      );

    expect(gate.verdict).toBe(CanaryVerdict.Pass);
    expect(gate.decision).toBe(CanaryGateDecision.Promote);
    expect(gate.pass).toBe(true);
    expect(gate.score).toBeGreaterThanOrEqual(75);
    expect(webMetric).toMatchObject({
      ok: true,
      pass: true,
      promote: true,
      abort: false,
      hold: false,
      decision: CanaryGateDecision.Promote,
      verdict: CanaryVerdict.Pass,
    });
    expect(gate.flagger).toMatchObject({
      status: "ok",
      httpStatusCode: 200,
      pass: true,
      decision: CanaryGateDecision.Promote,
      name: "checkout-rollout",
      namespace: "prod",
      phase: "confirm-rollout",
    });
  });

  test("maps Fail verdict to abort / HTTP 500 (or custom 409) when critical error rate degrades", async () => {
    const regressingReader: CanaryTelemetryReader = createStubTelemetryReader({
      span: {
        baselineTotalSpans: 2000,
        baselineErrorSpans: 10,
        canaryTotalSpans: 2000,
        canaryErrorSpans: 250,
      },
    });

    const { gate, flagger } =
      await ArgoRolloutsAdapter.evaluateFlaggerWebhookGate(
        {
          evaluationRequest: baseEvalRequest,
          rolloutName: "checkout-canary",
          namespace: "prod",
          phase: "rollout",
          evaluatedAt: WINDOW_END,
        },
        { telemetryReader: regressingReader },
      );

    expect(gate.verdict).toBe(CanaryVerdict.Fail);
    expect(gate.decision).toBe(CanaryGateDecision.Abort);
    expect(gate.pass).toBe(false);
    expect(gate.criticalFailures).toContain("error_rate");
    expect(flagger.status).toBe("fail");
    expect(flagger.httpStatusCode).toBe(500);
    expect(gate.argoRollouts.abort).toBe(true);
    expect(gate.argoRollouts.pass).toBe(false);

    const custom409: Awaited<
      ReturnType<typeof ArgoRolloutsAdapter.evaluateFlaggerWebhookGate>
    > = await ArgoRolloutsAdapter.evaluateFlaggerWebhookGate(
      {
        evaluationRequest: baseEvalRequest,
        failHttpStatusCode: 409,
        evaluatedAt: WINDOW_END,
      },
      { telemetryReader: regressingReader },
    );
    expect(custom409.flagger.httpStatusCode).toBe(409);
  });

  test("handles InsufficientData fail-closed by default (hold / 500) and honors abort / promote policy overrides", async () => {
    const sparseReader: CanaryTelemetryReader = createStubTelemetryReader({
      span: {
        baselineTotalSpans: 3,
        baselineErrorSpans: 0,
        canaryTotalSpans: 2,
        canaryErrorSpans: 0,
        baselineP50Ms: [20, 21],
        canaryP50Ms: [20, 22],
        baselineP95Ms: [50, 52],
        canaryP95Ms: [51, 53],
        baselineP99Ms: [90, 95],
        canaryP99Ms: [91, 96],
      },
      exception: {
        baselineExceptionCount: 0,
        canaryExceptionCount: 0,
      },
    });

    const defaultHold: Awaited<
      ReturnType<typeof ArgoRolloutsAdapter.evaluateFlaggerWebhookGate>
    > = await ArgoRolloutsAdapter.evaluateFlaggerWebhookGate(
      {
        evaluationRequest: baseEvalRequest,
        evaluatedAt: WINDOW_END,
      },
      { telemetryReader: sparseReader },
    );
    expect(defaultHold.gate.verdict).toBe(CanaryVerdict.InsufficientData);
    expect(defaultHold.gate.decision).toBe(CanaryGateDecision.Hold);
    expect(defaultHold.gate.pass).toBe(false);
    expect(defaultHold.flagger.status).toBe("hold");
    expect(defaultHold.flagger.httpStatusCode).toBe(500);

    const abortOverride: Awaited<
      ReturnType<typeof ArgoRolloutsAdapter.evaluateFlaggerWebhookGate>
    > = await ArgoRolloutsAdapter.evaluateFlaggerWebhookGate(
      {
        evaluationRequest: baseEvalRequest,
        insufficientDataPolicy: CanaryGateInsufficientDataPolicy.Abort,
        holdHttpStatusCode: 409,
        failHttpStatusCode: 409,
        evaluatedAt: WINDOW_END,
      },
      { telemetryReader: sparseReader },
    );
    expect(abortOverride.gate.decision).toBe(CanaryGateDecision.Abort);
    expect(abortOverride.gate.pass).toBe(false);
    expect(abortOverride.flagger.httpStatusCode).toBe(409);

    const promoteOverride: Awaited<
      ReturnType<typeof ArgoRolloutsAdapter.evaluateFlaggerWebhookGate>
    > = await ArgoRolloutsAdapter.evaluateFlaggerWebhookGate(
      {
        evaluationRequest: baseEvalRequest,
        insufficientDataPolicy: CanaryGateInsufficientDataPolicy.Promote,
        evaluatedAt: WINDOW_END,
      },
      { telemetryReader: sparseReader },
    );
    expect(promoteOverride.gate.decision).toBe(CanaryGateDecision.Promote);
    expect(promoteOverride.gate.pass).toBe(true);
    expect(promoteOverride.flagger.httpStatusCode).toBe(200);
  });

  test("handles Marginal verdict fail-closed by default and respects marginalPolicy overrides", () => {
    const fakeReport: CanaryGateEvaluationInput = {
      projectId: PROJECT_ID.toString(),
      serviceId: SERVICE_ID.toString(),
      baselineVersion: "1.0.0",
      canaryVersion: "1.1.0",
      startTime: WINDOW_START,
      endTime: WINDOW_END,
      bucketSizeInSeconds: 30,
      analysis: {
        verdict: CanaryVerdict.Marginal,
        score: 60,
        rawScore: 60,
        passThreshold: 75,
        marginalThreshold: 50,
        criticalFailures: [],
        insufficientCriticalMetrics: [],
        counts: {
          total: 5,
          passed: 3,
          improved: 0,
          degraded: 2,
          insufficientData: 0,
        },
        metrics: [],
        summary: "Canary is marginal with score 60/100.",
      },
    };

    const held: CanaryGateResponse = formatCanaryGateResponse({
      report: fakeReport,
      holdHttpStatusCode: 409,
    });
    expect(held.decision).toBe(CanaryGateDecision.Hold);
    expect(held.pass).toBe(false);
    expect(held.flagger.httpStatusCode).toBe(409);

    const aborted: CanaryGateResponse = formatCanaryGateResponse({
      report: fakeReport,
      marginalPolicy: CanaryGateMarginalPolicy.Abort,
    });
    expect(aborted.decision).toBe(CanaryGateDecision.Abort);
    expect(aborted.flagger.httpStatusCode).toBe(500);

    const promoted: CanaryGateResponse = formatCanaryGateResponse({
      report: fakeReport,
      marginalPolicy: CanaryGateMarginalPolicy.Promote,
    });
    expect(promoted.decision).toBe(CanaryGateDecision.Promote);
    expect(promoted.pass).toBe(true);
    expect(promoted.flagger.httpStatusCode).toBe(200);
  });

  test("parses Flagger and Argo Rollouts webhook payloads deterministically", () => {
    const flaggerParsed: ReturnType<typeof parseFlaggerWebhookPayload> =
      parseFlaggerWebhookPayload(
        {
          name: "checkout",
          namespace: "production",
          phase: "confirm-rollout",
          checksum: "abc123",
          metadata: {
            serviceId: SERVICE_ID.toString(),
            baselineVersion: "1.0.0",
            canaryVersion: "1.1.0",
            windowMinutes: "10",
          },
        },
        { insufficientDataPolicy: "abort" },
      );

    expect(flaggerParsed.flagger).toEqual({
      name: "checkout",
      namespace: "production",
      phase: "confirm-rollout",
      checksum: "abc123",
      metadata: {
        serviceId: SERVICE_ID.toString(),
        baselineVersion: "1.0.0",
        canaryVersion: "1.1.0",
        windowMinutes: "10",
      },
    });
    expect(flaggerParsed.gateInput["serviceId"]).toBe(SERVICE_ID.toString());
    expect(flaggerParsed.gateInput["baselineVersion"]).toBe("1.0.0");
    expect(flaggerParsed.gateInput["canaryVersion"]).toBe("1.1.0");
    expect(flaggerParsed.gateInput["insufficientDataPolicy"]).toBe("abort");
    expect(flaggerParsed.gateInput["provider"]).toBe(
      ProgressiveDeliveryProvider.Flagger,
    );

    const argoParsed: ReturnType<typeof parseArgoRolloutsWebhookPayload> =
      parseArgoRolloutsWebhookPayload({
        name: "checkout-rollout",
        namespace: "staging",
        serviceId: SERVICE_ID.toString(),
        stableHash: "v1-stable",
        canaryHash: "v2-canary",
      });

    expect(argoParsed.rolloutName).toBe("checkout-rollout");
    expect(argoParsed.namespace).toBe("staging");
    expect(argoParsed.gateInput["baselineVersion"]).toBe("v1-stable");
    expect(argoParsed.gateInput["canaryVersion"]).toBe("v2-canary");
    expect(argoParsed.gateInput["provider"]).toBe(
      ProgressiveDeliveryProvider.ArgoRollouts,
    );
  });
});
