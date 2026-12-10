import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { ProjectBillingRefusals } from "../../../../../Types/Billing/ProjectBillingRefusals";
import { PlanType } from "../../../../../Types/Billing/SubscriptionPlan";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import Exception from "../../../../../Types/Exception/Exception";
import { JSONArray, JSONObject, JSONValue } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import SloStatus from "../../../../../Types/ServiceLevelObjective/SloStatus";
import UserType from "../../../../../Types/UserType";
import { Port } from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import { EXCEPTION_ORIGINALS_SQL } from "../../../../../Server/Services/ExceptionInstanceService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import {
  RunOptions,
  RunReturnType,
} from "../../../../../Server/Types/Workflow/ComponentCode";
import VerifyProductionHealth from "../../../../../Server/Types/Workflow/Components/ProductionVerify/VerifyProductionHealth";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  CanaryCohortTelemetryQuery,
  CanaryCustomMetricSpec,
  CanaryExceptionCohortSnapshot,
  CanaryMetricCohortSnapshot,
  CanarySpanCohortSnapshot,
  CanaryTelemetryReader,
} from "../../../../../Server/Utils/Release/CanaryEvaluationService";
import {
  DefaultProductionHealthReader,
  ProductionHealthMode,
  ProductionHealthReader,
  ProductionHealthVerdict,
  ServiceMonitorHealthSnapshot,
  ServiceSloHealthSnapshot,
  ServiceSpanHealthSnapshot,
  VerifiedServiceSummary,
} from "../../../../../Server/Utils/Release/ProductionHealthVerifier";
import { setTestBillingEnabled } from "../../../Enterprise/TestBillingFlag";

/*
 * Billing on, as on OneUptime Cloud and in Common's CI, whose config.env
 * sets BILLING_ENABLED=true. There a step's props carry the project's plan
 * (WorkflowPrincipal), which this step reads through
 * ProjectService.getCurrentPlan before it reads the service or its
 * telemetry: from the database, which these tests do not have, so each test
 * stands the plan in (beforeEach below). Pinned rather than read from
 * config.env, so the suite takes the same path on every machine: left to
 * config.env, it took the self-hosted path locally and failed in CI, where
 * every run fell to "Database not connected" (#13347). The self-hosted
 * path, with billing off, has a test of its own.
 */
jest.mock("../../../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../../../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../../../Enterprise/TestBillingFlag",
    ) as typeof import("../../../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OTHER_SERVICE_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const FIXED_NOW: Date = new Date("2026-07-01T12:00:00.000Z");

function buildRunOptions(overrides?: Partial<RunOptions>): {
  options: RunOptions;
  logs: Array<string>;
} {
  const logs: Array<string> = [];
  const options: RunOptions = {
    log: (value: string | JSONObject | Error | JSONArray | JSONValue): void => {
      logs.push(typeof value === "string" ? value : JSON.stringify(value));
    },
    workflowId: overrides?.workflowId || WORKFLOW_ID,
    workflowLogId: overrides?.workflowLogId || WORKFLOW_LOG_ID,
    workflowName: overrides?.workflowName || "Post-Deploy Health Gate",
    projectId: overrides?.projectId || PROJECT_A,
    nodeId: overrides?.nodeId || "verify-health-1",
    onError: (exception: Exception): Exception => {
      return exception;
    },
    executeWorkflow: async (): Promise<void> => {},
  };

  return { options, logs };
}

function makeStubReader(overrides?: {
  service?: VerifiedServiceSummary | null;
  spanHealth?: ServiceSpanHealthSnapshot;
  exceptionCount?: number;
  slos?: Array<ServiceSloHealthSnapshot>;
  monitors?: Array<ServiceMonitorHealthSnapshot>;
  throwOnSpanRead?: Error;
}): {
  reader: ProductionHealthReader;
  verifyServiceSpy: ReturnType<typeof jest.fn>;
  spanReadSpy: ReturnType<typeof jest.fn>;
  exceptionReadSpy: ReturnType<typeof jest.fn>;
  sloReadSpy: ReturnType<typeof jest.fn>;
  monitorReadSpy: ReturnType<typeof jest.fn>;
} {
  const verifyServiceSpy: ReturnType<typeof jest.fn> = jest.fn(
    async (data: {
      projectId: ObjectID;
      serviceId: ObjectID;
      props: DatabaseCommonInteractionProps;
    }): Promise<VerifiedServiceSummary | null> => {
      if (overrides && "service" in overrides) {
        return overrides.service ?? null;
      }

      if (
        data.projectId.toString() === PROJECT_A.toString() &&
        data.serviceId.toString() === SERVICE_ID.toString()
      ) {
        return {
          serviceId: SERVICE_ID.toString(),
          name: "checkout-api",
        };
      }

      return null;
    },
  );

  const spanReadSpy: ReturnType<typeof jest.fn> = jest.fn(async () => {
    if (overrides?.throwOnSpanRead) {
      throw overrides.throwOnSpanRead;
    }

    return (
      overrides?.spanHealth || {
        totalSpans: 2_000,
        errorSpans: 10,
        p50LatencyMs: 32,
        p95LatencyMs: 98,
        p99LatencyMs: 145,
      }
    );
  });

  const exceptionReadSpy: ReturnType<typeof jest.fn> = jest.fn(async () => {
    return overrides?.exceptionCount ?? 2;
  });

  const sloReadSpy: ReturnType<typeof jest.fn> = jest.fn(async () => {
    return overrides?.slos || [];
  });

  const monitorReadSpy: ReturnType<typeof jest.fn> = jest.fn(async () => {
    return overrides?.monitors || [];
  });

  const reader: ProductionHealthReader = {
    verifyServiceInProject: verifyServiceSpy,
    readServiceSpanHealth: spanReadSpy,
    readServiceExceptionCount: exceptionReadSpy,
    readServiceSloHealth: sloReadSpy,
    readServiceMonitorHealth: monitorReadSpy,
  };

  return {
    reader,
    verifyServiceSpy,
    spanReadSpy,
    exceptionReadSpy,
    sloReadSpy,
    monitorReadSpy,
  };
}

function makeStubCanaryReader(data: {
  spans: CanarySpanCohortSnapshot;
  exceptions: CanaryExceptionCohortSnapshot;
}): {
  canaryReader: CanaryTelemetryReader;
  readSpansSpy: ReturnType<typeof jest.fn>;
} {
  const readSpansSpy: ReturnType<typeof jest.fn> = jest.fn(
    async (
      _query: CanaryCohortTelemetryQuery,
    ): Promise<CanarySpanCohortSnapshot> => {
      return data.spans;
    },
  );

  const canaryReader: CanaryTelemetryReader = {
    readSpanCohortTelemetry: readSpansSpy,
    readExceptionCohortTelemetry: async (
      _query: CanaryCohortTelemetryQuery,
    ): Promise<CanaryExceptionCohortSnapshot> => {
      return data.exceptions;
    },
    readMetricCohortTelemetry: async (
      _query: CanaryCohortTelemetryQuery & {
        metricSpec: CanaryCustomMetricSpec;
      },
    ): Promise<CanaryMetricCohortSnapshot> => {
      return {
        baselineValues: [],
        canaryValues: [],
      };
    },
  };

  return { canaryReader, readSpansSpy };
}

function makeDeterministicSeries(
  base: number,
  spread: number,
  length: number,
): Array<number> {
  const series: Array<number> = [];

  for (let i: number = 0; i < length; i++) {
    const offset: number = ((i % 5) - 2) * spread;
    series.push(Math.max(1, base + offset));
  }

  return series;
}

// The kinds of a run's breaches, in order.
function breachKinds(result: RunReturnType): Array<string> {
  return (result.returnValues["breaches"] as Array<{ kind: string }>).map(
    (breach: { kind: string }): string => {
      return breach.kind;
    },
  );
}

// The props the step handed a reader the first time it called it.
function propsHandedTo(
  spy: ReturnType<typeof jest.fn>,
): DatabaseCommonInteractionProps {
  return (spy.mock.calls[0]![0] as { props: DatabaseCommonInteractionProps })
    .props;
}

describe("VerifyProductionHealth Workflow Component", () => {
  let currentPlanSpy: SpyInstance<typeof ProjectService.getCurrentPlan>;

  beforeEach(() => {
    setTestBillingEnabled(true);

    // The project's plan, as ProjectService reads it on OneUptime Cloud.
    currentPlanSpy = jest
      .spyOn(ProjectService, "getCurrentPlan")
      .mockResolvedValue({
        plan: PlanType.Enterprise,
        isSubscriptionUnpaid: false,
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
    setTestBillingEnabled(false);
  });

  test("metadata registers verify-production-health with healthy and regressed ports", () => {
    const component: VerifyProductionHealth = new VerifyProductionHealth();

    expect(component.getMetadata().id).toBe(ComponentID.VerifyProductionHealth);
    expect(
      component.getMetadata().outPorts.map((port: Port): string => {
        return port.id;
      }),
    ).toEqual(["healthy", "regressed"]);
  });

  test("single-service mode routes to Healthy when telemetry, SLOs, and monitors are clean", async () => {
    const { reader } = makeStubReader({
      spanHealth: {
        totalSpans: 5_000,
        errorSpans: 15, // 0.3%
        p50LatencyMs: 28,
        p95LatencyMs: 88,
        p99LatencyMs: 140,
      },
      exceptionCount: 5, // 0.1%
      slos: [
        {
          sloId: "slo-1",
          name: "Checkout Availability",
          sloStatus: SloStatus.Healthy,
          deploymentsAllowed: true,
          burnRate: 0.4,
          targetPercentage: 99.9,
        },
      ],
      monitors: [
        {
          monitorId: "mon-1",
          name: "Checkout API HTTPS",
          statusName: "Operational",
          isOperational: true,
          isOffline: false,
        },
      ],
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "window-minutes": 15,
        "max-error-rate-percent": 2,
        "max-p99-latency-ms": 300,
        "max-exception-rate-percent": 1,
        "check-slos": true,
        "max-slo-burn-rate": 1.5,
        "check-monitors": true,
      },
      options,
    );

    expect(result.executePort?.id).toBe("healthy");
    expect(result.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Healthy,
    );
    expect(result.returnValues["mode"]).toBe(
      ProductionHealthMode.SingleService,
    );
    expect(result.returnValues["health-score"]).toBe(100);
    expect(result.returnValues["breaches"]).toEqual([]);
    expect(String(result.returnValues["summary"])).toContain("checkout-api");
    expect(result.returnValues["metrics"]).toMatchObject({
      serviceName: "checkout-api",
      windowMinutes: 15,
      totalSpans: 5_000,
      errorSpans: 15,
      errorRatePercent: 0.3,
      p99LatencyMs: 140,
      exceptionCount: 5,
      exceptionRatePercent: 0.1,
      slosChecked: 1,
      monitorsChecked: 1,
    });
  });

  test("single-service mode routes to Regressed on error-rate, p99 latency, and exception-rate breaches", async () => {
    const { reader } = makeStubReader({
      spanHealth: {
        totalSpans: 1_000,
        errorSpans: 120, // 12% > 5%
        p50LatencyMs: 120,
        p95LatencyMs: 420,
        p99LatencyMs: 920, // > 500ms
      },
      exceptionCount: 80, // 8% > 2%
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "max-error-rate-percent": 5,
        "max-p99-latency-ms": 500,
        "max-exception-rate-percent": 2,
      },
      options,
    );

    expect(result.executePort?.id).toBe("regressed");
    expect(result.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Regressed,
    );
    expect(Number(result.returnValues["health-score"])).toBeLessThan(60);

    const breaches: Array<{ kind: string }> = result.returnValues[
      "breaches"
    ] as Array<{ kind: string }>;
    const breachKinds: Array<string> = breaches.map(
      (b: { kind: string }): string => {
        return b.kind;
      },
    );
    expect(breachKinds).toEqual(
      expect.arrayContaining(["error_rate", "p99_latency", "exception_rate"]),
    );
  });

  test("single-service mode routes to Regressed on SLO burn-rate breach, deployment freeze, or unhealthy monitor", async () => {
    const { reader } = makeStubReader({
      spanHealth: {
        totalSpans: 2_000,
        errorSpans: 2, // 0.1%
        p50LatencyMs: 25,
        p95LatencyMs: 70,
        p99LatencyMs: 110,
      },
      exceptionCount: 0,
      slos: [
        {
          sloId: "slo-burn",
          name: "API Latency SLO",
          sloStatus: SloStatus.AtRisk,
          deploymentsAllowed: true,
          burnRate: 3.2,
          targetPercentage: 99.5,
        },
        {
          sloId: "slo-freeze",
          name: "Checkout Availability SLO",
          sloStatus: SloStatus.BudgetExhausted,
          deploymentsAllowed: false,
          errorBudgetPolicyTierName: "Freeze Tier",
          burnRate: 4.5,
          targetPercentage: 99.9,
        },
      ],
      monitors: [
        {
          monitorId: "mon-degraded",
          name: "Checkout Health Endpoint",
          statusName: "Offline",
          isOperational: false,
          isOffline: true,
        },
      ],
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "check-slos": true,
        "max-slo-burn-rate": 1,
        "check-monitors": true,
      },
      options,
    );

    expect(result.executePort?.id).toBe("regressed");
    expect(result.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Regressed,
    );

    const breaches: Array<{ kind: string }> = result.returnValues[
      "breaches"
    ] as Array<{ kind: string }>;
    const kinds: Array<string> = breaches.map((b: { kind: string }): string => {
      return b.kind;
    });
    expect(kinds).toEqual(
      expect.arrayContaining([
        "slo_burn_rate",
        "slo_deployment_freeze",
        "slo_budget_exhausted",
        "monitor_unhealthy",
      ]),
    );
  });

  test("single-service mode fails closed on zero telemetry by default, and allows Healthy when allow-insufficient-data is true", async () => {
    const { reader } = makeStubReader({
      spanHealth: {
        totalSpans: 0,
        errorSpans: 0,
        p50LatencyMs: null,
        p95LatencyMs: null,
        p99LatencyMs: null,
      },
      exceptionCount: 0,
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    // Fail-closed default
    const { options: opts1 } = buildRunOptions();
    const failClosed: RunReturnType = await component.run(
      { "service-id": SERVICE_ID.toString() },
      opts1,
    );
    expect(failClosed.executePort?.id).toBe("regressed");
    expect(failClosed.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.InsufficientData,
    );

    // Explicit opt-in allow-insufficient-data
    const { options: opts2 } = buildRunOptions();
    const allowed: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "allow-insufficient-data": true,
      },
      opts2,
    );
    expect(allowed.executePort?.id).toBe("healthy");
    expect(allowed.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.InsufficientData,
    );
  });

  test("canary mode routes to Healthy when CanaryEvaluationService scores Pass", async () => {
    const { reader } = makeStubReader();
    const { canaryReader } = makeStubCanaryReader({
      spans: {
        baselineTotalSpans: 2_000,
        baselineErrorSpans: 10, // 0.5%
        canaryTotalSpans: 2_000,
        canaryErrorSpans: 11, // 0.55%
        baselineP50Ms: makeDeterministicSeries(30, 1.5, 24),
        canaryP50Ms: makeDeterministicSeries(30.5, 1.5, 24),
        baselineP95Ms: makeDeterministicSeries(90, 3, 24),
        canaryP95Ms: makeDeterministicSeries(91, 3, 24),
        baselineP99Ms: makeDeterministicSeries(150, 4, 24),
        canaryP99Ms: makeDeterministicSeries(151, 4, 24),
      },
      exceptions: {
        baselineExceptionCount: 5,
        canaryExceptionCount: 5,
      },
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      canaryReader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "window-minutes": 10,
        "baseline-version": "v2.13.0",
        "canary-version": "v2.14.0",
      },
      options,
    );

    expect(result.executePort?.id).toBe("healthy");
    expect(result.returnValues["mode"]).toBe(ProductionHealthMode.Canary);
    expect(result.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Healthy,
    );
    expect(Number(result.returnValues["health-score"])).toBeGreaterThanOrEqual(
      80,
    );
    expect(result.returnValues["breaches"]).toEqual([]);
  });

  test("canary mode routes to Regressed when canary cohort regresses on error rate and p99 latency", async () => {
    const { reader } = makeStubReader();
    const { canaryReader } = makeStubCanaryReader({
      spans: {
        baselineTotalSpans: 2_000,
        baselineErrorSpans: 10, // 0.5%
        canaryTotalSpans: 2_000,
        canaryErrorSpans: 300, // 15% regression
        baselineP50Ms: makeDeterministicSeries(30, 1.5, 24),
        canaryP50Ms: makeDeterministicSeries(85, 3, 24),
        baselineP95Ms: makeDeterministicSeries(90, 3, 24),
        canaryP95Ms: makeDeterministicSeries(260, 6, 24),
        baselineP99Ms: makeDeterministicSeries(150, 4, 24),
        canaryP99Ms: makeDeterministicSeries(480, 10, 24),
      },
      exceptions: {
        baselineExceptionCount: 4,
        canaryExceptionCount: 160,
      },
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      canaryReader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "window-minutes": 10,
        "baseline-version": "v2.13.0",
        "canary-version": "v2.14.0",
      },
      options,
    );

    expect(result.executePort?.id).toBe("regressed");
    expect(result.returnValues["mode"]).toBe(ProductionHealthMode.Canary);
    expect(result.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Regressed,
    );
    const breaches: Array<{ kind: string }> = result.returnValues[
      "breaches"
    ] as Array<{ kind: string }>;
    expect(breaches.length).toBeGreaterThan(0);
    expect(
      breaches.some((b: { kind: string }): boolean => {
        return b.kind === "canary_regression";
      }),
    ).toBe(true);
  });

  test("canary mode handles InsufficientData fail-closed by default and Healthy when allow-insufficient-data is true", async () => {
    const { reader } = makeStubReader();
    const { canaryReader } = makeStubCanaryReader({
      spans: {
        baselineTotalSpans: 2,
        baselineErrorSpans: 0,
        canaryTotalSpans: 1,
        canaryErrorSpans: 0,
        baselineP50Ms: [20],
        canaryP50Ms: [22],
        baselineP95Ms: [40],
        canaryP95Ms: [42],
        baselineP99Ms: [60],
        canaryP99Ms: [62],
      },
      exceptions: {
        baselineExceptionCount: 0,
        canaryExceptionCount: 0,
      },
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      canaryReader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options: opts1 } = buildRunOptions();
    const failClosed: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "baseline-version": "v2.13.0",
        "canary-version": "v2.14.0",
      },
      opts1,
    );
    expect(failClosed.executePort?.id).toBe("regressed");
    expect(failClosed.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.InsufficientData,
    );

    const { options: opts2 } = buildRunOptions();
    const allowed: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "baseline-version": "v2.13.0",
        "canary-version": "v2.14.0",
        "allow-insufficient-data": true,
      },
      opts2,
    );
    expect(allowed.executePort?.id).toBe("healthy");
    expect(allowed.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.InsufficientData,
    );
  });

  test("enforces tenant isolation: service outside project fails closed without running ClickHouse queries", async () => {
    const { reader, spanReadSpy, exceptionReadSpy } = makeStubReader();
    const { canaryReader, readSpansSpy } = makeStubCanaryReader({
      spans: {
        baselineTotalSpans: 1000,
        baselineErrorSpans: 0,
        canaryTotalSpans: 1000,
        canaryErrorSpans: 0,
        baselineP50Ms: makeDeterministicSeries(20, 1, 20),
        canaryP50Ms: makeDeterministicSeries(20, 1, 20),
        baselineP95Ms: makeDeterministicSeries(50, 1, 20),
        canaryP95Ms: makeDeterministicSeries(50, 1, 20),
        baselineP99Ms: makeDeterministicSeries(90, 1, 20),
        canaryP99Ms: makeDeterministicSeries(90, 1, 20),
      },
      exceptions: { baselineExceptionCount: 0, canaryExceptionCount: 0 },
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      canaryReader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    // OTHER_SERVICE_ID does not belong to PROJECT_A.
    const { options } = buildRunOptions({ projectId: PROJECT_A });
    const result: RunReturnType = await component.run(
      {
        "service-id": OTHER_SERVICE_ID.toString(),
        "baseline-version": "v1",
        "canary-version": "v2",
      },
      options,
    );

    expect(result.executePort?.id).toBe("regressed");
    expect(result.returnValues["verdict"]).toBe(ProductionHealthVerdict.Error);
    expect(String(result.returnValues["summary"])).toContain("not found");
    expect(spanReadSpy).not.toHaveBeenCalled();
    expect(exceptionReadSpy).not.toHaveBeenCalled();
    expect(readSpansSpy).not.toHaveBeenCalled();
  });

  test("reads as the workflow, in its own project and on the project's plan, never as OneUptime itself", async () => {
    const { reader, verifyServiceSpy, sloReadSpy, monitorReadSpy } =
      makeStubReader();

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "check-slos": true,
        "check-monitors": true,
      },
      options,
    );

    expect(result.executePort?.id).toBe("healthy");
    expect(currentPlanSpy).toHaveBeenCalledTimes(1);
    expect(currentPlanSpy).toHaveBeenCalledWith(PROJECT_A);

    for (const spy of [verifyServiceSpy, sloReadSpy, monitorReadSpy]) {
      const props: DatabaseCommonInteractionProps = propsHandedTo(spy);

      expect(props.userType).toBe(UserType.Workflow);
      expect(props.isRoot).toBeFalsy();
      expect(props.isMasterAdmin).toBeFalsy();
      expect(props.userId).toBeUndefined();
      expect(props.tenantId?.toString()).toBe(PROJECT_A.toString());
      expect(props.workflowId?.toString()).toBe(WORKFLOW_ID.toString());
      expect(props.currentPlan).toBe(PlanType.Enterprise);
      expect(props.isSubscriptionUnpaid).toBe(false);
    }
  });

  test("on a server without billing (self-hosted), reads no plan and routes a clean service to Healthy", async () => {
    setTestBillingEnabled(false);

    const { reader, verifyServiceSpy } = makeStubReader();

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "check-slos": true,
        "check-monitors": true,
      },
      options,
    );

    expect(result.executePort?.id).toBe("healthy");
    expect(result.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Healthy,
    );
    expect(currentPlanSpy).not.toHaveBeenCalled();

    const props: DatabaseCommonInteractionProps =
      propsHandedTo(verifyServiceSpy);

    expect(props.userType).toBe(UserType.Workflow);
    expect(props.tenantId?.toString()).toBe(PROJECT_A.toString());
    expect(props.currentPlan).toBeUndefined();
  });

  test("fails closed, reading neither the service nor its telemetry, when the project's plan cannot be read", async () => {
    currentPlanSpy.mockRejectedValue(
      new BadDataException(ProjectBillingRefusals.noPlanYet),
    );

    const {
      reader,
      verifyServiceSpy,
      spanReadSpy,
      exceptionReadSpy,
      sloReadSpy,
      monitorReadSpy,
    } = makeStubReader();
    const { canaryReader, readSpansSpy } = makeStubCanaryReader({
      spans: {
        baselineTotalSpans: 2_000,
        baselineErrorSpans: 10,
        canaryTotalSpans: 2_000,
        canaryErrorSpans: 10,
        baselineP50Ms: makeDeterministicSeries(30, 1.5, 24),
        canaryP50Ms: makeDeterministicSeries(30, 1.5, 24),
        baselineP95Ms: makeDeterministicSeries(90, 3, 24),
        canaryP95Ms: makeDeterministicSeries(90, 3, 24),
        baselineP99Ms: makeDeterministicSeries(150, 4, 24),
        canaryP99Ms: makeDeterministicSeries(150, 4, 24),
      },
      exceptions: { baselineExceptionCount: 5, canaryExceptionCount: 5 },
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      canaryReader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    // Single-service mode, then canary mode.
    for (const [args, mode] of [
      [
        {
          "service-id": SERVICE_ID.toString(),
          "check-slos": true,
          "check-monitors": true,
        },
        ProductionHealthMode.SingleService,
      ],
      [
        {
          "service-id": SERVICE_ID.toString(),
          "baseline-version": "v2.13.0",
          "canary-version": "v2.14.0",
        },
        ProductionHealthMode.Canary,
      ],
    ] as Array<[JSONObject, ProductionHealthMode]>) {
      const { options } = buildRunOptions();
      const result: RunReturnType = await component.run(args, options);

      expect(result.executePort?.id).toBe("regressed");
      expect(result.returnValues["verdict"]).toBe(
        ProductionHealthVerdict.Error,
      );
      expect(String(result.returnValues["summary"])).toContain(
        ProjectBillingRefusals.noPlanYet,
      );
      // Its settings were sound: the plan is what could not be read (#13481).
      expect(result.returnValues["mode"]).toBe(mode);
      expect(breachKinds(result)).toEqual(["read_error"]);
    }

    expect(currentPlanSpy).toHaveBeenCalledTimes(2);
    expect(verifyServiceSpy).not.toHaveBeenCalled();
    expect(spanReadSpy).not.toHaveBeenCalled();
    expect(exceptionReadSpy).not.toHaveBeenCalled();
    expect(sloReadSpy).not.toHaveBeenCalled();
    expect(monitorReadSpy).not.toHaveBeenCalled();
    expect(readSpansSpy).not.toHaveBeenCalled();
  });

  test("fails closed on invalid arguments and backend reader errors", async () => {
    const { reader } = makeStubReader({
      throwOnSpanRead: new Error("ClickHouse query timeout"),
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    // Invalid UUID
    const { options: o1 } = buildRunOptions();
    const badUuid: RunReturnType = await component.run(
      { "service-id": "not-a-valid-uuid" },
      o1,
    );
    expect(badUuid.executePort?.id).toBe("regressed");
    expect(badUuid.returnValues["verdict"]).toBe(ProductionHealthVerdict.Error);

    // Only baseline-version without canary-version
    const { options: o2 } = buildRunOptions();
    const oneVersion: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "baseline-version": "v1.0.0",
      },
      o2,
    );
    expect(oneVersion.executePort?.id).toBe("regressed");
    expect(String(oneVersion.returnValues["summary"])).toContain(
      "Provide both Baseline Version and Canary Version",
    );

    // Identical baseline and canary versions
    const { options: o3 } = buildRunOptions();
    const sameVersion: RunReturnType = await component.run(
      {
        "service-id": SERVICE_ID.toString(),
        "baseline-version": "v1.0.0",
        "canary-version": "v1.0.0",
      },
      o3,
    );
    expect(sameVersion.executePort?.id).toBe("regressed");

    // ClickHouse reader throws -> fails closed cleanly
    const { options: o4 } = buildRunOptions();
    const queryFailure: RunReturnType = await component.run(
      { "service-id": SERVICE_ID.toString() },
      o4,
    );
    expect(queryFailure.executePort?.id).toBe("regressed");
    expect(queryFailure.returnValues["verdict"]).toBe(
      ProductionHealthVerdict.Error,
    );
    expect(String(queryFailure.returnValues["summary"])).toContain(
      "ClickHouse query timeout",
    );
  });

  /*
   * A run that stops says the mode it was set up in (#13481): a canary
   * run's was said to be single-service, whatever stopped it. Its versions
   * say it - one given alone too, which is refused.
   */
  test("a run that stops says the mode it was set up in: a canary run's is canary, whatever stops it", async () => {
    const { reader } = makeStubReader();
    const { canaryReader, readSpansSpy } = makeStubCanaryReader({
      spans: {
        baselineTotalSpans: 2_000,
        baselineErrorSpans: 10,
        canaryTotalSpans: 2_000,
        canaryErrorSpans: 10,
        baselineP50Ms: makeDeterministicSeries(30, 1.5, 24),
        canaryP50Ms: makeDeterministicSeries(30, 1.5, 24),
        baselineP95Ms: makeDeterministicSeries(90, 3, 24),
        canaryP95Ms: makeDeterministicSeries(90, 3, 24),
        baselineP99Ms: makeDeterministicSeries(150, 4, 24),
        canaryP99Ms: makeDeterministicSeries(150, 4, 24),
      },
      exceptions: { baselineExceptionCount: 5, canaryExceptionCount: 5 },
    });

    readSpansSpy.mockImplementation(async (): Promise<never> => {
      throw new Error("ClickHouse query timeout: canary cohorts");
    });

    const component: VerifyProductionHealth = new VerifyProductionHealth({
      reader,
      canaryReader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    for (const [args, mode] of [
      // A canary run whose service ID is not one.
      [
        {
          "service-id": "not-a-valid-uuid",
          "baseline-version": "v2.13.0",
          "canary-version": "v2.14.0",
        },
        ProductionHealthMode.Canary,
      ],
      // A canary run given one version alone.
      [
        { "service-id": SERVICE_ID.toString(), "canary-version": "v2.14.0" },
        ProductionHealthMode.Canary,
      ],
      // A canary run whose cohorts could not be read.
      [
        {
          "service-id": SERVICE_ID.toString(),
          "baseline-version": "v2.13.0",
          "canary-version": "v2.14.0",
        },
        ProductionHealthMode.Canary,
      ],
      // A single-service run given a window it cannot take.
      [
        { "service-id": SERVICE_ID.toString(), "window-minutes": 0 },
        ProductionHealthMode.SingleService,
      ],
      // A single-service run whose version is only blank.
      [
        { "service-id": "not-a-valid-uuid", "baseline-version": "  " },
        ProductionHealthMode.SingleService,
      ],
    ] as Array<[JSONObject, ProductionHealthMode]>) {
      const { options } = buildRunOptions();
      const result: RunReturnType = await component.run(args, options);

      expect(result.executePort?.id).toBe("regressed");
      expect(result.returnValues["verdict"]).toBe(
        ProductionHealthVerdict.Error,
      );
      expect({ args, mode: result.returnValues["mode"] }).toEqual({
        args,
        mode,
      });
    }

    expect(readSpansSpy).toHaveBeenCalledTimes(1);
  });

  /*
   * A run that stops tells a bad input from a failed read (#13481): every
   * failure was a validation_error, a database's or ClickHouse's too. A
   * setting the step refuses before it reads anything is a
   * validation_error; what fails once it reads - the service or its SLOs
   * in the database, its telemetry in ClickHouse - is a read_error.
   */
  test("a run that stops tells a bad input from a failed read: validation_error for a setting it refused, read_error for the database or ClickHouse", async () => {
    // Bad inputs: nothing is read.
    const bad: ReturnType<typeof makeStubReader> = makeStubReader();
    const refusing: VerifyProductionHealth = new VerifyProductionHealth({
      reader: bad.reader,
      nowProvider: () => {
        return FIXED_NOW;
      },
    });

    for (const args of [
      { "service-id": "not-a-valid-uuid" },
      { "service-id": SERVICE_ID.toString(), "window-minutes": 5000 },
      { "service-id": SERVICE_ID.toString(), "max-error-rate-percent": "x" },
      { "service-id": SERVICE_ID.toString(), "baseline-version": "v1.0.0" },
      {
        "service-id": SERVICE_ID.toString(),
        "baseline-version": "v1.0.0",
        "canary-version": "v1.0.0",
      },
    ] as Array<JSONObject>) {
      const { options } = buildRunOptions();
      const result: RunReturnType = await refusing.run(args, options);

      expect(result.executePort?.id).toBe("regressed");
      expect({ args, kinds: breachKinds(result) }).toEqual({
        args,
        kinds: ["validation_error"],
      });
    }

    expect(currentPlanSpy).not.toHaveBeenCalled();
    expect(bad.verifyServiceSpy).not.toHaveBeenCalled();

    // Failed reads: the service and its SLOs (the database), its spans (ClickHouse).
    const serviceRead: ReturnType<typeof makeStubReader> = makeStubReader();
    serviceRead.verifyServiceSpy.mockImplementation(
      async (): Promise<never> => {
        throw new Error("Connection terminated unexpectedly");
      },
    );
    const sloRead: ReturnType<typeof makeStubReader> = makeStubReader();
    sloRead.sloReadSpy.mockImplementation(async (): Promise<never> => {
      throw new Error("canceling statement due to statement timeout");
    });
    const spanRead: ReturnType<typeof makeStubReader> = makeStubReader({
      throwOnSpanRead: new Error("ClickHouse query timeout"),
    });

    for (const [stub, message] of [
      [serviceRead, "Connection terminated unexpectedly"],
      [sloRead, "canceling statement due to statement timeout"],
      [spanRead, "ClickHouse query timeout"],
    ] as Array<[ReturnType<typeof makeStubReader>, string]>) {
      const component: VerifyProductionHealth = new VerifyProductionHealth({
        reader: stub.reader,
        nowProvider: () => {
          return FIXED_NOW;
        },
      });
      const { options } = buildRunOptions();
      const result: RunReturnType = await component.run(
        { "service-id": SERVICE_ID.toString(), "check-slos": true },
        options,
      );

      expect(result.executePort?.id).toBe("regressed");
      expect(result.returnValues["verdict"]).toBe(
        ProductionHealthVerdict.Error,
      );
      expect(result.returnValues["mode"]).toBe(
        ProductionHealthMode.SingleService,
      );
      expect(result.returnValues["breaches"]).toEqual([
        { kind: "read_error", message },
      ]);
    }
  });

  test("DefaultProductionHealthReader builds strictly tenant-scoped, parameterized ClickHouse SQL", () => {
    const startTime: Date = new Date("2026-07-01T11:50:00.000Z");
    const endTime: Date = new Date("2026-07-01T12:00:00.000Z");

    const spanStatement: Statement =
      DefaultProductionHealthReader.buildServiceSpanStatement({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        startTime,
        endTime,
      });

    expect(spanStatement.query).toContain("WHERE projectId =");
    expect(spanStatement.query).toContain("AND primaryEntityId =");
    expect(spanStatement.query).toContain("AND isEntrySpan = 1");
    expect(spanStatement.query).toContain("AND retentionDate >= now()");
    expect(spanStatement.query).toContain("max_execution_time");
    expect(spanStatement.query).not.toContain(PROJECT_A.toString());
    expect(spanStatement.query).not.toContain(SERVICE_ID.toString());

    const exceptionStatement: Statement =
      DefaultProductionHealthReader.buildServiceExceptionStatement({
        projectId: PROJECT_A,
        serviceId: SERVICE_ID,
        startTime,
        endTime,
      });

    expect(exceptionStatement.query).toContain("WHERE projectId =");
    expect(exceptionStatement.query).toContain("AND primaryEntityId =");
    expect(exceptionStatement.query).toContain("AND retentionDate >= now()");
    expect(exceptionStatement.query).toContain(EXCEPTION_ORIGINALS_SQL);
    expect(exceptionStatement.query).not.toContain(PROJECT_A.toString());
    expect(exceptionStatement.query).not.toContain(SERVICE_ID.toString());
  });
});
