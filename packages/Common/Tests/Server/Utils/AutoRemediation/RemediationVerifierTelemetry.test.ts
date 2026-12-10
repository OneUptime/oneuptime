import Alert from "../../../../Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentStateTimeline from "../../../../Models/DatabaseModels/IncidentStateTimeline";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import RunbookExecution from "../../../../Models/DatabaseModels/RunbookExecution";
import ServiceLevelObjective from "../../../../Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "../../../../Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import AutoRemediationRuleEngineService from "../../../../Server/Services/AutoRemediationRuleEngineService";
import AutoRemediationSuggestionService from "../../../../Server/Services/AutoRemediationSuggestionService";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import IncidentFeedService from "../../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import MonitorService from "../../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../../Server/Services/MonitorStatusService";
import OnCallDutyPolicyExecutionLogService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import RunbookExecutionService from "../../../../Server/Services/RunbookExecutionService";
import ServiceLevelObjectiveBurnRateRuleService from "../../../../Server/Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveService from "../../../../Server/Services/ServiceLevelObjectiveService";
import SloHistoryService from "../../../../Server/Services/SloHistoryService";
import TraceAggregationService, {
  TraceAnalyticsTableRow,
} from "../../../../Server/Services/TraceAggregationService";
import {
  AiHoldAction,
  reviewAiHold,
} from "../../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import AiFirstResponderEligibility, {
  AiHoldFacts,
  decideAiHold,
} from "../../../../Server/Utils/AI/FirstResponder/AiFirstResponderEligibility";
import GitOpsInspector from "../../../../Server/Utils/AI/Remediation/GitOpsInspector";
import GitOpsLastingFixTrigger from "../../../../Server/Utils/AI/Remediation/GitOpsLastingFixTrigger";
import RemediationTrackRecordReader, {
  EarlierFix,
} from "../../../../Server/Utils/AI/Remediation/RemediationTrackRecordReader";
import AIMemory from "../../../../Server/Utils/AI/SRE/AIMemory";
import CommandPlanExecutor, {
  CommandPlanRollbackOutcome,
} from "../../../../Server/Utils/AutoRemediation/CommandPlanExecutor";
import RemediationVerifier from "../../../../Server/Utils/AutoRemediation/RemediationVerifier";
import TelemetryRemediationVerifier, {
  TelemetryVerificationVerdictStatus,
} from "../../../../Server/Utils/AutoRemediation/TelemetryRemediationVerifier";
import logger from "../../../../Server/Utils/Logger";
import ReadAudience from "../../../../Types/BaseDatabase/ReadAudience";
import { RemediationTrackRecordOutcome } from "../../../../Types/AutoRemediation/RemediationTrackRecord";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import {
  AiRemediationCommandPolicyVerdict,
  AiRemediationRollbackStatus,
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import {
  AiRemediationCommandGitOps,
  AiRemediationRevertWatch,
  GitOpsController,
} from "../../../../Types/AutoRemediation/AiRemediationGitOps";
import AutoRemediationExecutionMode from "../../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "../../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import {
  ExternalMcpToolCallPlanUtil,
  ExternalMcpToolCallStatus,
} from "../../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import {
  TelemetryVerificationBaseline,
  TelemetryVerificationSignalKind,
} from "../../../../Types/AutoRemediation/TelemetryVerificationBaseline";
import ObjectID from "../../../../Types/ObjectID";
import AiResourceType from "../../../../Types/ResourceAiAgent/AiResourceType";
import RunbookExecutionStatus from "../../../../Types/Runbook/RunbookExecutionStatus";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import SloHistoryMetricName from "../../../../Types/ServiceLevelObjective/SloHistoryMetricName";
import SloStatus from "../../../../Types/ServiceLevelObjective/SloStatus";
import { afterEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SUGGESTION_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const ALERT_ID: ObjectID = new ObjectID("dddddddd-dddd-4ddd-8ddd-dddddddddddd");
const EXECUTION_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);
const AI_RUN_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const CLUSTER_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const RESOURCE_ID: ObjectID = new ObjectID(
  "34343434-3434-4334-8334-343434343434",
);
const RUNNER_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SLO_ID: ObjectID = new ObjectID("66666666-6666-4666-8666-666666666666");
const STATE_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");

const FUTURE: Date = new Date(Date.now() + 10 * 60 * 1000);
const PAST: Date = new Date(Date.now() - 10 * 60 * 1000);
const EXECUTED_AGO: Date = new Date(Date.now() - 5 * 60 * 1000);

function mockJsonResult(rows: Array<Record<string, unknown>>): never {
  return {
    json: async (): Promise<{ data: Array<Record<string, unknown>> }> => {
      return { data: rows };
    },
  } as unknown as never;
}

function traceRow(data: {
  serviceId: ObjectID;
  count: number;
  errorCount: number;
  p99DurationMs: number;
}): TraceAnalyticsTableRow {
  return {
    groupValues: { primaryEntityId: data.serviceId.toString() },
    count: data.count,
    errorCount: data.errorCount,
    avgDurationMs: data.p99DurationMs / 2,
    p50DurationMs: data.p99DurationMs / 3,
    p90DurationMs: data.p99DurationMs * 0.8,
    p95DurationMs: data.p99DurationMs * 0.9,
    p99DurationMs: data.p99DurationMs,
    minDurationMs: 5,
    maxDurationMs: data.p99DurationMs * 1.2,
  };
}

function commandPlan(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    commands: [
      {
        sequence: 1,
        stepType: RunbookStepType.Kubectl,
        runnerId: RUNNER_ID.toString(),
        runnerNameSnapshot: "kubernetes-agent/prod",
        kubernetesClusterId: CLUSTER_ID.toString(),
        kubernetesClusterNameSnapshot: "prod",
        kubectlTier: "SafeWrite",
        command: "kubectl rollout restart deployment/checkout -n shop",
        rollbackCommand: "kubectl rollout undo deployment/checkout -n shop",
        timeoutInMs: 60000,
        rationale: "Restart wedged checkout pods",
        expectedEffect: "Error rate drops",
        policyVerdict: AiRemediationCommandPolicyVerdict.AutoApproved,
        execution: {
          status: "Succeeded",
          exitCode: 0,
          startedAt: EXECUTED_AGO.toISOString(),
          completedAt: EXECUTED_AGO.toISOString(),
        },
      },
    ],
    executionStatus: "Completed",
    executionStartedAt: EXECUTED_AGO.toISOString(),
    executionCompletedAt: EXECUTED_AGO.toISOString(),
    ...overrides,
  };
}

function pendingSuggestion(
  overrides: Partial<Record<string, unknown>> = {},
): AutoRemediationSuggestion {
  return {
    id: SUGGESTION_ID,
    _id: SUGGESTION_ID.toString(),
    projectId: PROJECT_ID,
    incidentId: INCIDENT_ID,
    aiRunId: AI_RUN_ID,
    kubernetesClusterId: CLUSTER_ID,
    suggestionType: AutoRemediationSuggestionType.CommandPlan,
    commandPlan: commandPlan(),
    verificationDeadlineAt: FUTURE,
    verificationWindowMinutes: 10,
    approvedAt: EXECUTED_AGO,
    autoResolveOnRecovery: false,
    ruleNameSnapshot: "Restart checkout pods",
    ...overrides,
  } as unknown as AutoRemediationSuggestion;
}

function mockPendingList(suggestion: AutoRemediationSuggestion): void {
  jest
    .spyOn(AutoRemediationSuggestionService, "findBy")
    .mockResolvedValueOnce([suggestion])
    .mockResolvedValue([]);
}

function mockCas(result: number = 1): jest.SpyInstance {
  return jest
    .spyOn(AutoRemediationSuggestionService, "attemptVerificationTransition")
    .mockResolvedValue(result as never);
}

function mockMonitorLessIncident(data: {
  services?: Array<{ id: ObjectID; name: string }>;
  slos?: Array<{ id: ObjectID; name: string }>;
}): void {
  jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
    id: INCIDENT_ID,
    projectId: PROJECT_ID,
    currentIncidentStateId: STATE_ID,
    monitors: [],
    services: data.services || [],
    serviceLevelObjectives: data.slos || [],
  } as unknown as Incident);
  jest
    .spyOn(IncidentStateService, "isResolvedIncidentState")
    .mockResolvedValue(false);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("RemediationVerifier — telemetry and SLO verification", () => {
  it("keeps monitor-backed verification 100% unchanged and never invokes telemetry verifier when monitors are attached", async () => {
    mockPendingList(pendingSuggestion());
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: PROJECT_ID,
      currentIncidentStateId: STATE_ID,
      monitors: [{ id: MONITOR_ID }],
      services: [{ id: SERVICE_ID, name: "checkout" }],
    } as unknown as Incident);
    jest
      .spyOn(IncidentStateService, "isResolvedIncidentState")
      .mockResolvedValue(false);
    jest.spyOn(MonitorService, "findOneById").mockResolvedValue({
      id: MONITOR_ID,
      currentMonitorStatusId: STATE_ID,
    } as unknown as Monitor);
    jest.spyOn(MonitorStatusService, "findOneById").mockResolvedValue({
      id: STATE_ID,
      isOperationalState: true,
    } as unknown as MonitorStatus);
    const telemetrySpy: jest.SpyInstance = jest.spyOn(
      TelemetryRemediationVerifier,
      "evaluateForSuggestion",
    );
    const cas: jest.SpyInstance = mockCas(1);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);

    await RemediationVerifier.verifyPendingRemediations();

    expect(telemetrySpy).not.toHaveBeenCalled();
    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Verified,
        }),
      }),
    );
  });

  it("verifies a monitor-less CommandPlan when linked service span error rate recovers, and auto-resolves when opted in", async () => {
    mockPendingList(pendingSuggestion({ autoResolveOnRecovery: true }));
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout-api" }],
    });

    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 300,
          errorCount: 75,
          p99DurationMs: 220,
        }),
      ])
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 120,
          errorCount: 1,
          p99DurationMs: 180,
        }),
      ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));

    const cas: jest.SpyInstance = mockCas(1);
    const feed: jest.SpyInstance = jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentStateTimelineService, "getResolvedStateIdForProject")
      .mockResolvedValue(STATE_ID);
    const resolveTimeline: jest.SpyInstance = jest
      .spyOn(IncidentStateTimelineService, "create")
      .mockResolvedValue({} as unknown as IncidentStateTimeline);

    await RemediationVerifier.verifyPendingRemediations();

    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Verified,
          verificationNote: expect.stringContaining("span error rate dropped"),
        }),
      }),
    );
    expect(feed).toHaveBeenCalledTimes(1);
    expect(resolveTimeline).toHaveBeenCalledWith(
      expect.objectContaining({
        data: expect.objectContaining({
          incidentId: INCIDENT_ID,
          incidentStateId: STATE_ID,
          rootCause: expect.stringContaining("service telemetry recovered"),
        }),
      }),
    );
  });

  it("verifies a monitor-less Runbook when linked service exception rate drops", async () => {
    mockPendingList(
      pendingSuggestion({
        suggestionType: AutoRemediationSuggestionType.Runbook,
        commandPlan: undefined,
        runbookExecutionId: EXECUTION_ID,
        runbookNameSnapshot: "Clear cache",
      }),
    );
    jest.spyOn(RunbookExecutionService, "findOneById").mockResolvedValue({
      id: EXECUTION_ID,
      status: RunbookExecutionStatus.Completed,
      startedAt: EXECUTED_AGO,
      completedAt: EXECUTED_AGO,
    } as unknown as RunbookExecution);
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "worker-svc" }],
    });
    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValue([]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValueOnce(
        mockJsonResult([{ primaryEntityId: SERVICE_ID.toString(), cnt: 45 }]),
      )
      .mockResolvedValueOnce(
        mockJsonResult([{ primaryEntityId: SERVICE_ID.toString(), cnt: 0 }]),
      );

    const cas: jest.SpyInstance = mockCas(1);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);

    await RemediationVerifier.verifyPendingRemediations();

    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Verified,
          verificationNote: expect.stringContaining("exception rate dropped"),
        }),
      }),
    );
  });

  it("verifies a monitor-less McpToolCalls fix on an Alert when linked service p99 latency drops", async () => {
    const mcpPlanJson: Record<string, unknown> =
      ExternalMcpToolCallPlanUtil.toJSON({
        calls: [
          {
            sequence: 1,
            serverId: "88888888-8888-4888-8888-888888888888",
            serverNameSnapshot: "AWS",
            toolName: "scale_service",
            arguments: { desiredCount: 6 },
            status: ExternalMcpToolCallStatus.Succeeded,
            startedAt: EXECUTED_AGO.toISOString(),
            completedAt: EXECUTED_AGO.toISOString(),
          },
        ],
      });

    mockPendingList(
      pendingSuggestion({
        incidentId: undefined,
        alertId: ALERT_ID,
        suggestionType: AutoRemediationSuggestionType.McpToolCalls,
        commandPlan: undefined,
        mcpToolCallPlan: mcpPlanJson,
      }),
    );
    jest.spyOn(AlertService, "findOneById").mockResolvedValue({
      id: ALERT_ID,
      projectId: PROJECT_ID,
      currentAlertStateId: STATE_ID,
      monitorId: undefined,
      services: [{ id: SERVICE_ID, name: "search-api" }],
      serviceLevelObjectives: [],
    } as unknown as Alert);
    jest
      .spyOn(AlertStateService, "isResolvedAlertState")
      .mockResolvedValue(false);

    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 200,
          errorCount: 0,
          p99DurationMs: 2400,
        }),
      ])
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 100,
          errorCount: 0,
          p99DurationMs: 380,
        }),
      ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));

    const cas: jest.SpyInstance = mockCas(1);
    const alertFeed: jest.SpyInstance = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined as never);

    await RemediationVerifier.verifyPendingRemediations();

    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Verified,
          verificationNote: expect.stringContaining("p99 latency dropped"),
        }),
      }),
    );
    expect(alertFeed).toHaveBeenCalledTimes(1);
  });

  it("stays Pending and persists baseline while telemetry is still degraded inside the window", async () => {
    mockPendingList(pendingSuggestion({ verificationDeadlineAt: FUTURE }));
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout-api" }],
    });
    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 200,
          errorCount: 50,
          p99DurationMs: 200,
        }),
      ])
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 80,
          errorCount: 20,
          p99DurationMs: 210,
        }),
      ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));

    const persistBaseline: jest.SpyInstance = jest
      .spyOn(CommandPlanExecutor, "recordTelemetryVerificationBaseline")
      .mockResolvedValue(undefined);
    const cas: jest.SpyInstance = mockCas(1);

    await RemediationVerifier.verifyPendingRemediations();

    expect(cas).not.toHaveBeenCalled();
    expect(persistBaseline).toHaveBeenCalledWith(
      expect.objectContaining({
        suggestionId: SUGGESTION_ID,
        baseline: expect.objectContaining({
          services: expect.arrayContaining([
            expect.objectContaining({
              serviceId: SERVICE_ID.toString(),
              errorRate: 0.25,
            }),
          ]),
        }),
      }),
    );
  });

  it("fails verification, executes rollback, and triggers Round-2 follow-up when service telemetry stays degraded past deadline", async () => {
    mockPendingList(pendingSuggestion({ verificationDeadlineAt: PAST }));
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout-api" }],
    });
    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 200,
          errorCount: 50,
          p99DurationMs: 200,
        }),
      ])
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 100,
          errorCount: 28,
          p99DurationMs: 220,
        }),
      ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));

    const cas: jest.SpyInstance = mockCas(1);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AutoRemediationSuggestionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    const rollback: jest.SpyInstance = jest
      .spyOn(CommandPlanExecutor, "executeRollback")
      .mockResolvedValue({
        rollbackStatus: AiRemediationRollbackStatus.Completed,
        rolledBack: 1,
        failed: 0,
        leftForHuman: 0,
        summary: "Rollback completed: 1 command(s) undone.",
      } as CommandPlanRollbackOutcome);
    const followUp: jest.SpyInstance = jest
      .spyOn(
        AutoRemediationRuleEngineService,
        "startFollowUpClusterRemediation",
      )
      .mockResolvedValue(true);

    await RemediationVerifier.verifyPendingRemediations();

    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          verificationNote: expect.stringContaining("span error rate remains"),
        }),
      }),
    );
    expect(rollback).toHaveBeenCalledTimes(1);
    expect(followUp).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        incidentId: INCIDENT_ID,
      }),
    );
  });

  it("handles insufficient post-remediation span volume: stays Pending before deadline and Skipped quietly after deadline", async () => {
    // 1. Before deadline -> stays Pending
    mockPendingList(pendingSuggestion({ verificationDeadlineAt: FUTURE }));
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout-api" }],
    });
    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 200,
          errorCount: 40,
          p99DurationMs: 150,
        }),
      ])
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 5,
          errorCount: 0,
          p99DurationMs: 100,
        }),
      ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));
    jest
      .spyOn(CommandPlanExecutor, "recordTelemetryVerificationBaseline")
      .mockResolvedValue(undefined);
    const casPending: jest.SpyInstance = mockCas(1);

    await RemediationVerifier.verifyPendingRemediations();
    expect(casPending).not.toHaveBeenCalled();

    // 2. After deadline -> settles Skipped quietly (no feed item, no rollback)
    jest.restoreAllMocks();
    mockPendingList(pendingSuggestion({ verificationDeadlineAt: PAST }));
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout-api" }],
    });
    jest
      .spyOn(TraceAggregationService, "getAnalyticsTable")
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 200,
          errorCount: 40,
          p99DurationMs: 150,
        }),
      ])
      .mockResolvedValueOnce([
        traceRow({
          serviceId: SERVICE_ID,
          count: 5,
          errorCount: 0,
          p99DurationMs: 100,
        }),
      ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));
    const casSkipped: jest.SpyInstance = mockCas(1);
    const feed: jest.SpyInstance = jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    const rollback: jest.SpyInstance = jest.spyOn(
      CommandPlanExecutor,
      "executeRollback",
    );

    await RemediationVerifier.verifyPendingRemediations();

    expect(casSkipped).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Skipped,
        }),
      }),
    );
    expect(feed).not.toHaveBeenCalled();
    expect(rollback).not.toHaveBeenCalled();
  });

  it("verifies SLO-backed recovery when burn rate drops below threshold and triggers rollback + resource Round-2 when still burning", async () => {
    // 1. SLO recovered -> Verified
    mockPendingList(pendingSuggestion({ autoResolveOnRecovery: true }));
    mockMonitorLessIncident({
      slos: [{ id: SLO_ID, name: "API Availability" }],
    });
    jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([
      {
        id: SLO_ID,
        name: "API Availability",
        isEnabled: true,
        isArchived: false,
        sloStatus: SloStatus.Healthy,
        currentBurnRate: 0.3,
        lastEvaluatedAt: new Date(EXECUTED_AGO.getTime() + 2 * 60 * 1000),
      } as unknown as ServiceLevelObjective,
    ]);
    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([
        {
          id: new ObjectID("55555555-5555-4555-8555-555555555501"),
          serviceLevelObjectiveId: SLO_ID,
          burnRateThreshold: 14.4,
          longWindowInMinutes: 60,
        } as unknown as ServiceLevelObjectiveBurnRateRule,
      ]);
    jest.spyOn(SloHistoryService, "executeQuery").mockResolvedValue(
      mockJsonResult([
        {
          sloId: SLO_ID.toString(),
          metricName: SloHistoryMetricName.BurnRate,
          latestValue: 19.5,
        },
      ]),
    );
    const casVerified: jest.SpyInstance = mockCas(1);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentStateTimelineService, "getResolvedStateIdForProject")
      .mockResolvedValue(STATE_ID);
    const resolveTimeline: jest.SpyInstance = jest
      .spyOn(IncidentStateTimelineService, "create")
      .mockResolvedValue({} as unknown as IncidentStateTimeline);

    await RemediationVerifier.verifyPendingRemediations();

    expect(casVerified).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Verified,
          verificationNote: expect.stringContaining("SLO recovered"),
        }),
      }),
    );
    expect(resolveTimeline).toHaveBeenCalledWith(
      expect.objectContaining({
        data: expect.objectContaining({
          rootCause: expect.stringContaining("SLO recovered"),
        }),
      }),
    );

    // 2. SLO still burning past deadline on a resource round -> Failed + rollback + resource Round-2
    jest.restoreAllMocks();
    mockPendingList(
      pendingSuggestion({
        verificationDeadlineAt: PAST,
        kubernetesClusterId: undefined,
        resourceType: AiResourceType.Host,
        resourceId: RESOURCE_ID,
      }),
    );
    mockMonitorLessIncident({
      slos: [{ id: SLO_ID, name: "API Availability" }],
    });
    jest.spyOn(ServiceLevelObjectiveService, "findBy").mockResolvedValue([
      {
        id: SLO_ID,
        name: "API Availability",
        isEnabled: true,
        isArchived: false,
        sloStatus: SloStatus.AtRisk,
        currentBurnRate: 17.2,
        lastEvaluatedAt: new Date(EXECUTED_AGO.getTime() + 2 * 60 * 1000),
      } as unknown as ServiceLevelObjective,
    ]);
    jest
      .spyOn(ServiceLevelObjectiveBurnRateRuleService, "findBy")
      .mockResolvedValue([
        {
          id: new ObjectID("55555555-5555-4555-8555-555555555501"),
          serviceLevelObjectiveId: SLO_ID,
          burnRateThreshold: 14.4,
          longWindowInMinutes: 60,
        } as unknown as ServiceLevelObjectiveBurnRateRule,
      ]);
    jest.spyOn(SloHistoryService, "executeQuery").mockResolvedValue(
      mockJsonResult([
        {
          sloId: SLO_ID.toString(),
          metricName: SloHistoryMetricName.BurnRate,
          latestValue: 19.5,
        },
      ]),
    );
    const casFailed: jest.SpyInstance = mockCas(1);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AutoRemediationSuggestionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    const rollback: jest.SpyInstance = jest
      .spyOn(CommandPlanExecutor, "executeRollback")
      .mockResolvedValue({
        rollbackStatus: AiRemediationRollbackStatus.Completed,
        rolledBack: 1,
        failed: 0,
        leftForHuman: 0,
        summary: "Rollback completed: 1 command(s) undone.",
      } as CommandPlanRollbackOutcome);
    const resourceFollowUp: jest.SpyInstance = jest
      .spyOn(
        AutoRemediationRuleEngineService,
        "startFollowUpResourceRemediation",
      )
      .mockResolvedValue(true);

    await RemediationVerifier.verifyPendingRemediations();

    expect(casFailed).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          verificationNote: expect.stringContaining("SLO recovery not met"),
        }),
      }),
    );
    expect(rollback).toHaveBeenCalledTimes(1);
    expect(resourceFollowUp).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        resourceType: AiResourceType.Host,
        resourceId: RESOURCE_ID,
        incidentId: INCIDENT_ID,
      }),
    );
  });

  it("respects GitOps holdsUntilDeadline and putBack detection on monitor-less telemetry-verified CommandPlans", async () => {
    const argo: AiRemediationCommandGitOps = {
      controller: GitOpsController.ArgoCD,
      ownerKind: "Application",
      ownerName: "shop",
      evidence: "annotation argocd.argoproj.io/tracking-id",
      objectKind: "deployment",
      objectName: "checkout",
      objectNamespace: "shop",
      putsBack: true,
      reconcilesOnItsOwn: true,
      summary: 'Argo CD Application "shop" declares deployment/checkout.',
    };
    const watch: AiRemediationRevertWatch = {
      kind: "deployment",
      name: "checkout",
      namespace: "shop",
      fields: [{ path: "spec.replicas", before: "1", after: "3" }],
      capturedAt: EXECUTED_AGO.toISOString(),
    };
    const storedBaseline: TelemetryVerificationBaseline = {
      capturedAt: EXECUTED_AGO.toISOString(),
      executedAt: EXECUTED_AGO.toISOString(),
      preWindowMinutes: 15,
      services: [
        {
          serviceId: SERVICE_ID.toString(),
          serviceName: "checkout",
          windowStart: new Date(
            EXECUTED_AGO.getTime() - 15 * 60 * 1000,
          ).toISOString(),
          windowEnd: EXECUTED_AGO.toISOString(),
          spanCount: 200,
          errorSpanCount: 50,
          errorRate: 0.25,
          p99DurationMs: 200,
          exceptionCount: 0,
          exceptionRatePerMinute: 0,
        },
      ],
    };

    const planWithGitOps: Record<string, unknown> = {
      commands: [
        {
          sequence: 1,
          stepType: RunbookStepType.Kubectl,
          runnerId: RUNNER_ID.toString(),
          runnerNameSnapshot: "kubernetes-agent/prod",
          kubernetesClusterId: CLUSTER_ID.toString(),
          kubernetesClusterNameSnapshot: "prod",
          kubectlTier: "SafeWrite",
          command: "kubectl scale deployment/checkout --replicas=3 -n shop",
          rollbackCommand:
            "kubectl scale deployment/checkout --replicas=1 -n shop",
          timeoutInMs: 60000,
          rationale: "Scale up checkout",
          expectedEffect: "Error rate drops",
          policyVerdict: AiRemediationCommandPolicyVerdict.AutoApproved,
          gitOps: argo,
          revertWatch: watch,
          execution: {
            status: "Succeeded",
            exitCode: 0,
            startedAt: EXECUTED_AGO.toISOString(),
            completedAt: EXECUTED_AGO.toISOString(),
          },
        },
      ],
      executionStatus: "Completed",
      executionStartedAt: EXECUTED_AGO.toISOString(),
      executionCompletedAt: EXECUTED_AGO.toISOString(),
      telemetryVerificationBaseline: storedBaseline,
    };

    mockPendingList(
      pendingSuggestion({
        commandPlan: planWithGitOps,
        verificationDeadlineAt: FUTURE,
      }),
    );
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout" }],
    });
    jest
      .spyOn(TelemetryRemediationVerifier, "evaluateForSuggestion")
      .mockResolvedValue({
        status: TelemetryVerificationVerdictStatus.Recovered,
        signalKind: TelemetryVerificationSignalKind.ServiceTelemetry,
        canWait: false,
        summary: "Service telemetry recovered.",
      });
    jest
      .spyOn(GitOpsInspector, "checkRevertWatchOnCluster")
      .mockResolvedValue(["spec.replicas"]);
    jest
      .spyOn(CommandPlanExecutor, "recordRevertChecks")
      .mockResolvedValue(undefined);
    const triggerLastingFix: jest.SpyInstance = jest
      .spyOn(GitOpsLastingFixTrigger, "triggerAfterVerification")
      .mockResolvedValue(undefined as never);
    const cas: jest.SpyInstance = mockCas(1);
    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    const rollback: jest.SpyInstance = jest
      .spyOn(CommandPlanExecutor, "executeRollback")
      .mockResolvedValue(undefined as never);

    await RemediationVerifier.verifyPendingRemediations();

    // Even though service telemetry recovered, controller drift fails verification and triggers lasting GitOps fix.
    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Failed,
        }),
      }),
    );
    // Once the rollback settled, never before it (#13500).
    expect(triggerLastingFix).toHaveBeenCalledTimes(1);
    expect(rollback.mock.invocationCallOrder[0]!).toBeLessThan(
      triggerLastingFix.mock.invocationCallOrder[0]!,
    );
  });

  it("falls back to Skipped quietly when neither monitors nor linked services or SLOs exist", async () => {
    mockPendingList(pendingSuggestion());
    mockMonitorLessIncident({ services: [], slos: [] });
    const cas: jest.SpyInstance = mockCas(1);
    const feed: jest.SpyInstance = jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);

    await RemediationVerifier.verifyPendingRemediations();

    expect(cas).toHaveBeenCalledWith(
      expect.objectContaining({
        set: expect.objectContaining({
          verificationStatus: AutoRemediationVerificationStatus.Skipped,
        }),
      }),
    );
    expect(feed).not.toHaveBeenCalled();
  });
});

describe("FirstResponder, AIMemory, and RemediationTrackRecord interactions on monitor-less subjects", () => {
  const baseFacts: AiHoldFacts = {
    recordKind: "incident",
    isCreatedByPerson: false,
    isHighestSeverity: false,
    otherRecordsOpenedRecently: 0,
    planNeededToHold: null,
    investigationNotStartedCode: null,
    isAutomaticFixingOn: true,
    hasMonitor: false,
    hasTelemetryOrSloSignal: true,
    unattendedFixTargetCount: 1,
    hasRecentAiResolvedRecurrence: false,
  };

  it("AiFirstResponderEligibility holds pages for monitor-less subjects with linked services or SLOs, and stops on recurrence", async () => {
    expect(decideAiHold(baseFacts)).toEqual({ canHold: true });
    expect(
      decideAiHold({ ...baseFacts, hasTelemetryOrSloSignal: false }),
    ).toEqual({
      canHold: false,
      reason: "No monitor is linked to check a fix against.",
    });
    expect(
      decideAiHold({ ...baseFacts, hasRecentAiResolvedRecurrence: true }),
    ).toEqual({
      canHold: false,
      reason:
        "OneUptime AI resolved a recent incident for this service or SLO within 24 hours, and it is back.",
    });

    // Server recurrence helper matches recent AI-resolved incident sharing the same SLO.
    const previousIncidentId: ObjectID = new ObjectID(
      "cccccccc-cccc-4ccc-8ccc-000000000001",
    );
    jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
      .mockResolvedValue([
        {
          id: new ObjectID("99999999-9999-4999-8999-000000000001"),
          triggeredByIncidentId: previousIncidentId,
        } as unknown as OnCallDutyPolicyExecutionLog,
      ]);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([
      {
        id: previousIncidentId,
        services: [],
        serviceLevelObjectives: [{ id: SLO_ID }],
      } as unknown as Incident,
    ]);

    expect(
      await AiFirstResponderEligibility.hasRecentAiResolvedIncidentOfSignals({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        serviceIds: [],
        sloIds: [SLO_ID.toString()],
      }),
    ).toBe(true);
  });

  it("reviewAiHold resolves the held page on Verified, keeps hold on Round-2 after Failed, and hands off on terminal Failed", () => {
    const now: Date = new Date("2026-12-07T14:10:00.000Z");

    expect(
      reviewAiHold({
        recordKind: "incident",
        now,
        investigationStatus: AIRunStatus.Completed,
        isRemediationEvaluated: true,
        suggestions: [
          {
            status: AutoRemediationSuggestionStatus.AutoExecuted,
            executionMode: AutoRemediationExecutionMode.FullAuto,
            verificationStatus: AutoRemediationVerificationStatus.Verified,
          },
        ],
      }),
    ).toEqual({ action: AiHoldAction.Resolve });

    expect(
      reviewAiHold({
        recordKind: "incident",
        now,
        investigationStatus: AIRunStatus.Completed,
        isRemediationEvaluated: true,
        suggestions: [
          {
            status: AutoRemediationSuggestionStatus.AutoExecuted,
            executionMode: AutoRemediationExecutionMode.FullAuto,
            verificationStatus: AutoRemediationVerificationStatus.Failed,
          },
          {
            status: AutoRemediationSuggestionStatus.Planning,
            executionMode: AutoRemediationExecutionMode.FullAuto,
          },
        ],
      }),
    ).toEqual({ action: AiHoldAction.Keep });

    expect(
      reviewAiHold({
        recordKind: "incident",
        now,
        investigationStatus: AIRunStatus.Completed,
        isRemediationEvaluated: true,
        suggestions: [
          {
            status: AutoRemediationSuggestionStatus.AutoExecuted,
            executionMode: AutoRemediationExecutionMode.FullAuto,
            verificationStatus: AutoRemediationVerificationStatus.Failed,
          },
        ],
      }).action,
    ).toBe(AiHoldAction.HandOff);
  });

  it("telemetry/SLO-verified fixes are read by AIMemory and counted by RemediationTrackRecordReader", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    const verifiedRow: AutoRemediationSuggestion = pendingSuggestion({
      status: AutoRemediationSuggestionStatus.AutoExecuted,
      verificationStatus: AutoRemediationVerificationStatus.Verified,
      verificationNote:
        "The AI command remediation completed and recovery was verified within the verification window. Service telemetry recovered.",
      createdAt: EXECUTED_AGO,
    });

    const openAudience: ReadAudience = {
      _type: "ReadAudience",
      projectId: PROJECT_ID.toString(),
      ownedOnlyPermissions: [],
      labelledPermissions: [],
      named: {},
      telemetryBlockedIds: [],
    };

    jest
      .spyOn(AutoRemediationSuggestionService, "findBy")
      .mockResolvedValue([verifiedRow]);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([
      {
        id: INCIDENT_ID,
        title: "Checkout error rate spike",
        incidentNumber: 42,
        isPrivate: false,
      } as unknown as Incident,
    ]);

    const memoryFixes: Map<string, string> = await AIMemory.readVerifiedFixes({
      projectId: PROJECT_ID,
      incidentIds: [INCIDENT_ID],
      readAudience: openAudience,
    });

    expect(memoryFixes.get(INCIDENT_ID.toString())).toContain(
      "kubectl rollout restart deployment/checkout -n shop",
    );

    const earlierFixes: Array<EarlierFix> =
      await RemediationTrackRecordReader.readEarlierFixes({
        projectId: PROJECT_ID,
        target: {
          kubernetesClusterId: CLUSTER_ID.toString(),
        },
        readAudience: openAudience,
      });

    expect(earlierFixes).toHaveLength(1);
    expect(earlierFixes[0]?.outcome).toBe(RemediationTrackRecordOutcome.Worked);
    expect(earlierFixes[0]?.changes[0]?.command).toBe(
      "kubectl rollout restart deployment/checkout -n shop",
    );
  });

  it("captureTelemetryBaseline skips monitor-backed subjects and captures baseline for monitor-less subjects", async () => {
    // 1. Monitor-backed -> returns null
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
      id: INCIDENT_ID,
      projectId: PROJECT_ID,
      monitors: [{ id: MONITOR_ID }],
      services: [{ id: SERVICE_ID, name: "checkout" }],
    } as unknown as Incident);
    jest.spyOn(MonitorService, "findOneById").mockResolvedValue({
      id: MONITOR_ID,
      currentMonitorStatusId: STATE_ID,
    } as unknown as Monitor);
    jest.spyOn(MonitorStatusService, "findOneById").mockResolvedValue({
      id: STATE_ID,
      isOperationalState: false,
    } as unknown as MonitorStatus);

    expect(
      await RemediationVerifier.captureTelemetryBaseline(pendingSuggestion()),
    ).toBeNull();

    // 2. Monitor-less with linked service -> returns TelemetryVerificationBaseline
    jest.restoreAllMocks();
    mockMonitorLessIncident({
      services: [{ id: SERVICE_ID, name: "checkout" }],
    });
    jest.spyOn(TraceAggregationService, "getAnalyticsTable").mockResolvedValue([
      traceRow({
        serviceId: SERVICE_ID,
        count: 100,
        errorCount: 25,
        p99DurationMs: 400,
      }),
    ]);
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(mockJsonResult([]));

    const captured: TelemetryVerificationBaseline | null =
      await RemediationVerifier.captureTelemetryBaseline(pendingSuggestion());

    expect(captured?.services).toHaveLength(1);
    expect(captured?.services?.[0]?.errorRate).toBeCloseTo(0.25);
  });

  it("CommandPlanExecutor.recordTelemetryVerificationBaseline persists once and preserves an existing baseline", async () => {
    const fakeMutex: SemaphoreMutex = {} as SemaphoreMutex;
    jest.spyOn(Semaphore, "lock").mockResolvedValue(fakeMutex);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);

    const baseline: TelemetryVerificationBaseline = {
      capturedAt: EXECUTED_AGO.toISOString(),
      executedAt: EXECUTED_AGO.toISOString(),
      preWindowMinutes: 15,
      services: [
        {
          serviceId: SERVICE_ID.toString(),
          serviceName: "checkout",
          windowStart: new Date(
            EXECUTED_AGO.getTime() - 15 * 60 * 1000,
          ).toISOString(),
          windowEnd: EXECUTED_AGO.toISOString(),
          spanCount: 200,
          errorSpanCount: 40,
          errorRate: 0.2,
          p99DurationMs: 300,
          exceptionCount: 0,
          exceptionRatePerMinute: 0,
        },
      ],
    };

    const findSpy: jest.SpyInstance = jest
      .spyOn(AutoRemediationSuggestionService, "findOneBy")
      .mockResolvedValueOnce({
        id: SUGGESTION_ID,
        commandPlan: commandPlan(),
      } as unknown as AutoRemediationSuggestion)
      .mockResolvedValueOnce({
        id: SUGGESTION_ID,
        commandPlan: commandPlan({ telemetryVerificationBaseline: baseline }),
      } as unknown as AutoRemediationSuggestion);
    const updateSpy: jest.SpyInstance = jest
      .spyOn(AutoRemediationSuggestionService, "updateOneById")
      .mockResolvedValue(undefined as never);

    await CommandPlanExecutor.recordTelemetryVerificationBaseline({
      suggestionId: SUGGESTION_ID,
      baseline,
    });
    expect(updateSpy).toHaveBeenCalledTimes(1);

    // Second write when baseline is already stored must be a no-op (immutable baseline).
    await CommandPlanExecutor.recordTelemetryVerificationBaseline({
      suggestionId: SUGGESTION_ID,
      baseline: { ...baseline, preWindowMinutes: 30 },
    });
    expect(findSpy).toHaveBeenCalledTimes(2);
    expect(updateSpy).toHaveBeenCalledTimes(1);
  });

  it("AiFirstResponderEligibility.hasRecentAiResolvedAlertOfSignals detects recurrence on monitor-less alerts", async () => {
    const prevAlertId: ObjectID = new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-000000000001",
    );
    jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
      .mockResolvedValue([
        {
          id: new ObjectID("99999999-9999-4999-8999-000000000002"),
          triggeredByAlertId: prevAlertId,
        } as unknown as OnCallDutyPolicyExecutionLog,
      ]);
    jest.spyOn(AlertService, "findBy").mockResolvedValue([
      {
        id: prevAlertId,
        services: [{ id: SERVICE_ID }],
        serviceLevelObjectives: [],
      } as unknown as Alert,
    ]);

    expect(
      await AiFirstResponderEligibility.hasRecentAiResolvedAlertOfSignals({
        projectId: PROJECT_ID,
        alertId: ALERT_ID,
        serviceIds: [SERVICE_ID.toString()],
        sloIds: [],
      }),
    ).toBe(true);
  });
});
