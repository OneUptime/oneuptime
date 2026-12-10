import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import PositiveNumber from "Common/Types/PositiveNumber";
import BadDataException from "Common/Types/Exception/BadDataException";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import MetricsViewConfig from "Common/Types/Metrics/MetricsViewConfig";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import MetricMonitorResponse from "Common/Types/Monitor/MetricMonitor/MetricMonitorResponse";
import ProfileMonitorResponse from "Common/Types/Monitor/ProfileMonitor/ProfileMonitorResponse";
import {
  MetricMonitorQueryLanguage,
  MonitorStepMetricMonitorUtil,
} from "Common/Types/Monitor/MonitorStepMetricMonitor";
import { MonitorStepProfileMonitorUtil } from "Common/Types/Monitor/MonitorStepProfileMonitor";
import { MonitorStepKubernetesMonitorUtil } from "Common/Types/Monitor/MonitorStepKubernetesMonitor";
import { MonitorStepDockerMonitorUtil } from "Common/Types/Monitor/MonitorStepDockerMonitor";
import { MonitorStepHostMonitorUtil } from "Common/Types/Monitor/MonitorStepHostMonitor";
import { MonitorStepPodmanMonitorUtil } from "Common/Types/Monitor/MonitorStepPodmanMonitor";
import { MonitorStepProxmoxMonitorUtil } from "Common/Types/Monitor/MonitorStepProxmoxMonitor";
import { MonitorStepOpenStackMonitorUtil } from "Common/Types/Monitor/MonitorStepOpenStackMonitor";
import { MonitorStepVMwareMonitorUtil } from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import { MonitorStepXcpNgMonitorUtil } from "Common/Types/Monitor/MonitorStepXcpNgMonitor";
import { MonitorStepDockerSwarmMonitorUtil } from "Common/Types/Monitor/MonitorStepDockerSwarmMonitor";
import { MonitorStepCephMonitorUtil } from "Common/Types/Monitor/MonitorStepCephMonitor";
import { MonitorStepStorageArrayMonitorUtil } from "Common/Types/Monitor/MonitorStepStorageArrayMonitor";
import { MonitorStepIoTMonitorUtil } from "Common/Types/Monitor/MonitorStepIoTMonitor";
import ObjectID from "Common/Types/ObjectID";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import { ReceivingPeriod } from "Common/Utils/Telemetry/ReceivingGaps";
import MonitorService from "Common/Server/Services/MonitorService";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import LogService from "Common/Server/Services/LogService";
import SpanService from "Common/Server/Services/SpanService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import LlmConversationService from "Common/Server/Services/LlmConversationService";
import ProfileService from "Common/Server/Services/ProfileService";
import MetricService from "Common/Server/Services/MetricService";
import MetricTypeService from "Common/Server/Services/MetricTypeService";
import HostService from "Common/Server/Services/HostService";
import IoTFleetService from "Common/Server/Services/IoTFleetService";
import IoTDeviceCredentialService from "Common/Server/Services/IoTDeviceCredentialService";
import InstanceReceivingPeriodService from "Common/Server/Services/InstanceReceivingPeriodService";
import InstanceIngestLossPeriodService from "Common/Server/Services/InstanceIngestLossPeriodService";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import TelemetryIngestBacklog from "Common/Server/Utils/Telemetry/TelemetryIngestBacklog";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import logger from "Common/Server/Utils/Logger";
import {
  getTelemetryMonitorStepConfigProblem,
  monitorCeph,
  monitorDocker,
  monitorDockerSwarm,
  monitorHost,
  monitorIoT,
  monitorKubernetes,
  monitorMetric,
  monitorOpenStack,
  monitorPodman,
  monitorProfile,
  monitorProxmox,
  monitorStorageArray,
  monitorVMware,
  monitorXcpNg,
  processTelemetryMonitorEvaluationFromQueue,
} from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";

/*
 * Regression tests for GitHub issue #13009 and all sibling telemetry monitor
 * missing-config paths:
 *
 *   1. A metric-backed monitor saved without its type-specific sub-config
 *      (Metrics, Kubernetes, Docker, Host, Podman, Proxmox, OpenStack,
 *      VMware, XCP-ng, Docker Swarm, Ceph, Storage Array, IoT Device) or
 *      with an empty/unparseable PromQL expression must be skipped cleanly by
 *      processTelemetryMonitorEvaluationFromQueue — logging a clear warning,
 *      never querying ClickHouse, never mutating monitor status, and never
 *      throwing/retrying BullMQ jobs forever.
 *   2. A telemetry job whose monitor lacks projectId, changed to a
 *      non-telemetry type, or has an empty step must also skip cleanly.
 *   3. Profiles monitors without a saved profileMonitor sub-config must fall
 *      back to MonitorStepProfileMonitorUtil.getDefault() and evaluate,
 *      matching Logs, Traces, Exceptions, SecurityEvents, and Llm.
 *   4. All 13 metric-backed evaluators must tolerate partial/missing
 *      metricViewConfig or malformed queryConfigs without crashing with a
 *      TypeError, while preserving their direct-call BadDataException guard
 *      when the type-specific sub-config itself is absent.
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn(), getQueue: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), findAllBy: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return { __esModule: true, default: { monitorResource: jest.fn() } };
});

jest.mock("Common/Server/Services/LogService", () => {
  return { __esModule: true, default: { countBy: jest.fn() } };
});

jest.mock("Common/Server/Services/SpanService", () => {
  return { __esModule: true, default: { countBy: jest.fn() } };
});

jest.mock("Common/Server/Services/ExceptionInstanceService", () => {
  return {
    __esModule: true,
    default: {
      countBy: jest.fn(),
      findBy: jest.fn(),
      countByFingerprint: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/TelemetryExceptionService", () => {
  return {
    __esModule: true,
    default: {
      getResolvedOrArchivedFingerprints: jest.fn(),
      countBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/SecurityEventService", () => {
  return { __esModule: true, default: { countBy: jest.fn() } };
});

jest.mock("Common/Server/Services/LlmConversationService", () => {
  return { __esModule: true, default: { countAnswers: jest.fn() } };
});

jest.mock("Common/Server/Services/ProfileService", () => {
  return { __esModule: true, default: { countBy: jest.fn() } };
});

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: {
      aggregateBy: jest.fn(),
      findBy: jest.fn(),
      readSeriesArrivals: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MetricTypeService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/HostService", () => {
  return {
    __esModule: true,
    default: { getExpectedHostIdentifiers: jest.fn() },
  };
});

jest.mock("Common/Server/Services/IoTFleetService", () => {
  return { __esModule: true, default: { findOneBy: jest.fn() } };
});

jest.mock("Common/Server/Services/IoTDeviceCredentialService", () => {
  return {
    __esModule: true,
    default: { getExpectedDeviceExternalIds: jest.fn() },
  };
});

jest.mock("Common/Server/Services/InstanceReceivingPeriodService", () => {
  return { __esModule: true, default: { readLedger: jest.fn() } };
});

jest.mock("Common/Server/Services/InstanceIngestLossPeriodService", () => {
  return { __esModule: true, default: { readLossPeriods: jest.fn() } };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const SECOND: number = 1_000;
const HOUR: number = 60 * 60 * SECOND;

const monitorId: ObjectID = ObjectID.generate();
const projectId: ObjectID = ObjectID.generate();

// The monitor findOneById reads, with the steps given.
function monitorRead(data: {
  projectId: ObjectID | undefined;
  monitorType: MonitorType | undefined;
  steps: Array<MonitorStep>;
  isArchived?: boolean;
}): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.id = monitorId;

  if (data.projectId) {
    monitor.projectId = data.projectId;
  }

  if (data.monitorType) {
    monitor.monitorType = data.monitorType;
  }

  monitor.monitorSteps = new MonitorSteps();
  monitor.monitorSteps.setMonitorStepsInstanceArray(data.steps);

  if (data.isArchived !== undefined) {
    monitor.isArchived = data.isArchived;
  }

  return monitor;
}

const findOneById: jest.MockedFunction<typeof MonitorService.findOneById> =
  jest.mocked(MonitorService.findOneById);
const monitorResource: jest.MockedFunction<
  typeof MonitorResourceUtil.monitorResource
> = jest.mocked(MonitorResourceUtil.monitorResource);
const logCountBy: jest.MockedFunction<typeof LogService.countBy> = jest.mocked(
  LogService.countBy,
);
const spanCountBy: jest.MockedFunction<typeof SpanService.countBy> =
  jest.mocked(SpanService.countBy);
const exceptionCountByFingerprint: jest.MockedFunction<
  typeof ExceptionInstanceService.countByFingerprint
> = jest.mocked(ExceptionInstanceService.countByFingerprint);
const resolvedFingerprints: jest.MockedFunction<
  typeof TelemetryExceptionService.getResolvedOrArchivedFingerprints
> = jest.mocked(TelemetryExceptionService.getResolvedOrArchivedFingerprints);
const securityEventCountBy: jest.MockedFunction<
  typeof SecurityEventService.countBy
> = jest.mocked(SecurityEventService.countBy);
const llmCountAnswers: jest.MockedFunction<
  typeof LlmConversationService.countAnswers
> = jest.mocked(LlmConversationService.countAnswers);
const profileCountBy: jest.MockedFunction<typeof ProfileService.countBy> =
  jest.mocked(ProfileService.countBy);
const metricAggregateBy: jest.MockedFunction<typeof MetricService.aggregateBy> =
  jest.mocked(MetricService.aggregateBy);
const metricFindBy: jest.MockedFunction<typeof MetricService.findBy> =
  jest.mocked(MetricService.findBy);
const metricReadSeriesArrivals: jest.MockedFunction<
  typeof MetricService.readSeriesArrivals
> = jest.mocked(MetricService.readSeriesArrivals);
const metricTypeFindBy: jest.MockedFunction<typeof MetricTypeService.findBy> =
  jest.mocked(MetricTypeService.findBy);
const expectedHosts: jest.MockedFunction<
  typeof HostService.getExpectedHostIdentifiers
> = jest.mocked(HostService.getExpectedHostIdentifiers);
const iotFleetFindOneBy: jest.MockedFunction<typeof IoTFleetService.findOneBy> =
  jest.mocked(IoTFleetService.findOneBy);
const expectedIoTDevices: jest.MockedFunction<
  typeof IoTDeviceCredentialService.getExpectedDeviceExternalIds
> = jest.mocked(IoTDeviceCredentialService.getExpectedDeviceExternalIds);
const readLedger: jest.MockedFunction<
  typeof InstanceReceivingPeriodService.readLedger
> = jest.mocked(InstanceReceivingPeriodService.readLedger);
const readLossPeriods: jest.MockedFunction<
  typeof InstanceIngestLossPeriodService.readLossPeriods
> = jest.mocked(InstanceIngestLossPeriodService.readLossPeriods);
const mockedLogger: {
  debug: jest.Mock;
  warn: jest.Mock;
  error: jest.Mock;
} = logger as unknown as {
  debug: jest.Mock;
  warn: jest.Mock;
  error: jest.Mock;
};

type MetricEvaluator = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<MetricMonitorResponse>;

interface MetricBackedCase {
  monitorType: MonitorType;
  expectedProblem: string;
  evaluator: MetricEvaluator;
  buildConfiguredStep: (
    viewConfig?: MetricsViewConfig | undefined,
  ) => MonitorStep;
}

const sampleMetricViewConfig: MetricsViewConfig = {
  queryConfigs: [
    {
      metricAliasData: {
        metricVariable: "a",
        title: "CPU",
        description: undefined,
        legend: undefined,
        legendUnit: undefined,
      },
      metricQueryData: {
        filterData: {
          metricName: "system.cpu.utilization",
          attributes: {},
          aggegationType: MetricsAggregationType.Avg,
          aggregateBy: {},
        },
      },
    } as MetricQueryConfigData,
  ],
  formulaConfigs: [],
};

const METRIC_BACKED_CASES: Array<MetricBackedCase> = [
  {
    monitorType: MonitorType.Metrics,
    expectedProblem: "Metric config is missing",
    evaluator: monitorMetric,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setMetricMonitor({
        ...MonitorStepMetricMonitorUtil.getDefault(),
        rollingTime: RollingTime.Past1Minute,
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.Kubernetes,
    expectedProblem: "Kubernetes monitor config is missing",
    evaluator: monitorKubernetes,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setKubernetesMonitor({
        ...MonitorStepKubernetesMonitorUtil.getDefault(),
        clusterIdentifier: "prod-cluster",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.Docker,
    expectedProblem: "Docker monitor config is missing",
    evaluator: monitorDocker,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setDockerMonitor({
        ...MonitorStepDockerMonitorUtil.getDefault(),
        hostIdentifier: "docker-01",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.Host,
    expectedProblem: "Host monitor config is missing",
    evaluator: monitorHost,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setHostMonitor({
        ...MonitorStepHostMonitorUtil.getDefault(),
        hostIdentifier: "host-01",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.Podman,
    expectedProblem: "Podman monitor config is missing",
    evaluator: monitorPodman,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setPodmanMonitor({
        ...MonitorStepPodmanMonitorUtil.getDefault(),
        hostIdentifier: "podman-01",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.Proxmox,
    expectedProblem: "Proxmox monitor config is missing",
    evaluator: monitorProxmox,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setProxmoxMonitor({
        ...MonitorStepProxmoxMonitorUtil.getDefault(),
        clusterIdentifier: "pve-cluster",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.OpenStack,
    expectedProblem: "OpenStack monitor config is missing",
    evaluator: monitorOpenStack,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setOpenStackMonitor({
        ...MonitorStepOpenStackMonitorUtil.getDefault(),
        cloudIdentifier: "prod-cloud",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.VMware,
    expectedProblem: "VMware monitor config is missing",
    evaluator: monitorVMware,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setVMwareMonitor({
        ...MonitorStepVMwareMonitorUtil.getDefault(),
        vcenterIdentifier: "vcenter-01",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.XcpNg,
    expectedProblem:
      "This XCP-ng monitor step has no XCP-ng settings. Edit the monitor and pick its XCP-ng pool.",
    evaluator: monitorXcpNg,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setXcpNgMonitor({
        ...MonitorStepXcpNgMonitorUtil.getDefault(),
        poolIdentifier: "b1b2c3d4-0000-4000-8000-000000000001",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.DockerSwarm,
    expectedProblem: "Docker Swarm monitor config is missing",
    evaluator: monitorDockerSwarm,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setDockerSwarmMonitor({
        ...MonitorStepDockerSwarmMonitorUtil.getDefault(),
        clusterIdentifier: "swarm-prod",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.Ceph,
    expectedProblem: "Ceph monitor config is missing",
    evaluator: monitorCeph,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setCephMonitor({
        ...MonitorStepCephMonitorUtil.getDefault(),
        clusterIdentifier: "ceph-prod",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.StorageArray,
    expectedProblem: "Storage Array monitor config is missing",
    evaluator: monitorStorageArray,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setStorageArrayMonitor({
        ...MonitorStepStorageArrayMonitorUtil.getDefault(),
        arrayIdentifier: "pure-array-01",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
  {
    monitorType: MonitorType.IoTDevice,
    expectedProblem: "IoT monitor config is missing",
    evaluator: monitorIoT,
    buildConfiguredStep: (viewConfig?: MetricsViewConfig): MonitorStep => {
      const step: MonitorStep = new MonitorStep();
      step.setIoTMonitor({
        ...MonitorStepIoTMonitorUtil.getDefault(),
        fleetIdentifier: "warehouse",
        metricViewConfig: viewConfig as MetricsViewConfig,
      });
      return step;
    },
  },
];

const SIGNAL_DEFAULT_TYPES: Array<MonitorType> = [
  MonitorType.Logs,
  MonitorType.Traces,
  MonitorType.Exceptions,
  MonitorType.Profiles,
  MonitorType.SecurityEvents,
  MonitorType.Llm,
];

function givenHealthyReceiving(): void {
  const now: number = Date.now();
  const periods: Array<ReceivingPeriod> = [
    {
      startedAt: new Date(now - 24 * HOUR),
      lastReceivingAt: new Date(now - 5 * SECOND),
    },
  ];
  readLedger.mockResolvedValue({
    periods,
    latestReceivingAt: periods[0]!.lastReceivingAt,
    now: new Date(now),
  });
  readLossPeriods.mockResolvedValue([]);
  jest
    .spyOn(TelemetryIngestBacklog, "getOldestWaitingSince")
    .mockResolvedValue(null);
}

beforeEach(() => {
  ReceivingCoverage.clearCache();
  findOneById.mockReset();
  // A check that matched nothing: the job reads nothing back.
  monitorResource
    .mockReset()
    .mockResolvedValue({ monitorId: monitorId, rootCause: null });
  logCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  spanCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  exceptionCountByFingerprint
    .mockReset()
    .mockResolvedValue(new Map<string, number>());
  resolvedFingerprints.mockReset().mockResolvedValue([]);
  securityEventCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  llmCountAnswers
    .mockReset()
    .mockResolvedValue({ answerCount: 0, badAnswerCount: 0 });
  profileCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  metricAggregateBy.mockReset().mockResolvedValue({ data: [] });
  metricFindBy.mockReset().mockResolvedValue([]);
  metricReadSeriesArrivals.mockReset().mockResolvedValue([]);
  metricTypeFindBy.mockReset().mockResolvedValue([]);
  expectedHosts.mockReset().mockResolvedValue([]);
  iotFleetFindOneBy.mockReset().mockResolvedValue(null);
  expectedIoTDevices.mockReset().mockResolvedValue([]);
  readLedger.mockReset();
  readLossPeriods.mockReset();
  mockedLogger.debug.mockReset();
  mockedLogger.warn.mockReset();
  mockedLogger.error.mockReset();
  jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
  givenHealthyReceiving();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getTelemetryMonitorStepConfigProblem", () => {
  test("covers every telemetry monitor type", () => {
    const testedTypes: Set<MonitorType> = new Set([
      ...SIGNAL_DEFAULT_TYPES,
      ...METRIC_BACKED_CASES.map((item: MetricBackedCase) => {
        return item.monitorType;
      }),
    ]);

    expect(testedTypes).toEqual(
      new Set(MonitorTypeHelper.getTelemetryMonitorTypes()),
    );
  });

  test.each(SIGNAL_DEFAULT_TYPES)(
    "%s returns null even when its sub-config is missing (falls back to defaults)",
    (monitorType: MonitorType) => {
      expect(
        getTelemetryMonitorStepConfigProblem({
          monitorType,
          monitorStep: new MonitorStep(),
        }),
      ).toBeNull();
    },
  );

  test.each(METRIC_BACKED_CASES)(
    "$monitorType reports its missing sub-config and passes once configured",
    (item: MetricBackedCase) => {
      expect(
        getTelemetryMonitorStepConfigProblem({
          monitorType: item.monitorType,
          monitorStep: new MonitorStep(),
        }),
      ).toBe(item.expectedProblem);

      expect(
        getTelemetryMonitorStepConfigProblem({
          monitorType: item.monitorType,
          monitorStep: item.buildConfiguredStep(sampleMetricViewConfig),
        }),
      ).toBeNull();
    },
  );

  test.each([
    ["empty expression", ""],
    ["whitespace expression", "   "],
    ["unparseable expression", "sum("],
    ["range vector expression", "up[5m]"],
  ])(
    "Metrics monitor in PromQL mode reports %s",
    (_label: string, promQLQuery: string) => {
      const step: MonitorStep = new MonitorStep();
      step.setMetricMonitor({
        ...MonitorStepMetricMonitorUtil.getDefault(),
        queryLanguage: MetricMonitorQueryLanguage.PromQL,
        promQLQuery,
      });

      const problem: string | null = getTelemetryMonitorStepConfigProblem({
        monitorType: MonitorType.Metrics,
        monitorStep: step,
      });

      expect(problem).toEqual(expect.any(String));
      expect(problem!.length).toBeGreaterThan(0);
    },
  );

  test("Metrics monitor in PromQL mode passes with a valid expression", () => {
    const step: MonitorStep = new MonitorStep();
    step.setMetricMonitor({
      ...MonitorStepMetricMonitorUtil.getDefault(),
      queryLanguage: MetricMonitorQueryLanguage.PromQL,
      promQLQuery: "up",
    });

    expect(
      getTelemetryMonitorStepConfigProblem({
        monitorType: MonitorType.Metrics,
        monitorStep: step,
      }),
    ).toBeNull();
  });

  test("reports unsupported non-telemetry monitor types", () => {
    expect(
      getTelemetryMonitorStepConfigProblem({
        monitorType: MonitorType.Website,
        monitorStep: new MonitorStep(),
      }),
    ).toBe("Monitor type is not supported");
  });
});

describe("processTelemetryMonitorEvaluationFromQueue: skips unconfigured monitors cleanly", () => {
  test.each(METRIC_BACKED_CASES)(
    "$monitorType with missing sub-config completes without throwing, querying ClickHouse, or updating status",
    async (item: MetricBackedCase) => {
      const planSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ReceivingCoverage,
        "planTelemetryEvaluation",
      );

      findOneById.mockResolvedValue(
        monitorRead({
          projectId: projectId,
          monitorType: item.monitorType,
          steps: [new MonitorStep()],
        }),
      );

      await expect(
        processTelemetryMonitorEvaluationFromQueue({
          monitorId: monitorId.toString(),
          projectId: projectId.toString(),
          queuedAt: new Date(),
        }),
      ).resolves.toBeUndefined();

      expect(planSpy).not.toHaveBeenCalled();
      expect(metricAggregateBy).not.toHaveBeenCalled();
      expect(monitorResource).not.toHaveBeenCalled();
      expect(mockedLogger.error).not.toHaveBeenCalled();
      expect(mockedLogger.warn).toHaveBeenCalledTimes(1);
      expect(mockedLogger.warn.mock.calls[0]![0]).toContain(
        monitorId.toString(),
      );
      expect(mockedLogger.warn.mock.calls[0]![0]).toContain(item.monitorType);
      expect(mockedLogger.warn.mock.calls[0]![0]).toContain(
        item.expectedProblem,
      );
    },
  );

  test("Metrics monitor in PromQL mode with invalid expression skips cleanly without throwing", async () => {
    const planSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ReceivingCoverage,
      "planTelemetryEvaluation",
    );

    const step: MonitorStep = new MonitorStep();
    step.setMetricMonitor({
      ...MonitorStepMetricMonitorUtil.getDefault(),
      queryLanguage: MetricMonitorQueryLanguage.PromQL,
      promQLQuery: "sum(",
    });

    findOneById.mockResolvedValue(
      monitorRead({
        projectId: projectId,
        monitorType: MonitorType.Metrics,
        steps: [step],
      }),
    );

    await expect(
      processTelemetryMonitorEvaluationFromQueue({
        monitorId: monitorId.toString(),
        projectId: projectId.toString(),
        queuedAt: new Date(),
      }),
    ).resolves.toBeUndefined();

    expect(planSpy).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
    expect(mockedLogger.warn).toHaveBeenCalledTimes(1);
    expect(mockedLogger.warn.mock.calls[0]![0]).toContain(
      "The PromQL expression does not parse",
    );
  });

  test("monitor missing projectId skips cleanly without throwing", async () => {
    const planSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ReceivingCoverage,
      "planTelemetryEvaluation",
    );

    findOneById.mockResolvedValue(
      monitorRead({
        projectId: undefined,
        monitorType: MonitorType.Metrics,
        steps: [new MonitorStep()],
      }),
    );

    await expect(
      processTelemetryMonitorEvaluationFromQueue({
        monitorId: monitorId.toString(),
        projectId: projectId.toString(),
        queuedAt: new Date(),
      }),
    ).resolves.toBeUndefined();

    expect(planSpy).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
    expect(mockedLogger.warn).toHaveBeenCalledTimes(1);
  });

  test.each([MonitorType.Website, MonitorType.Manual, undefined])(
    "monitor whose type is %s skips cleanly without throwing",
    async (monitorType: MonitorType | undefined) => {
      const planSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ReceivingCoverage,
        "planTelemetryEvaluation",
      );

      findOneById.mockResolvedValue(
        monitorRead({
          projectId: projectId,
          monitorType: monitorType,
          steps: [new MonitorStep()],
        }),
      );

      await expect(
        processTelemetryMonitorEvaluationFromQueue({
          monitorId: monitorId.toString(),
          projectId: projectId.toString(),
          queuedAt: new Date(),
        }),
      ).resolves.toBeUndefined();

      expect(planSpy).not.toHaveBeenCalled();
      expect(monitorResource).not.toHaveBeenCalled();
      expect(mockedLogger.error).not.toHaveBeenCalled();
      expect(mockedLogger.warn).not.toHaveBeenCalled();
    },
  );

  test("monitor whose first step has undefined data skips cleanly without throwing", async () => {
    const step: MonitorStep = new MonitorStep();
    step.data = undefined;

    findOneById.mockResolvedValue(
      monitorRead({
        projectId: projectId,
        monitorType: MonitorType.Metrics,
        steps: [step],
      }),
    );

    await expect(
      processTelemetryMonitorEvaluationFromQueue({
        monitorId: monitorId.toString(),
        projectId: projectId.toString(),
        queuedAt: new Date(),
      }),
    ).resolves.toBeUndefined();

    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });

  test("paused Metrics monitor with missing config stops at pause check without warning", async () => {
    findOneById.mockResolvedValue(
      monitorRead({
        projectId: projectId,
        monitorType: MonitorType.Metrics,
        steps: [new MonitorStep()],
        isArchived: true,
      }),
    );

    await expect(
      processTelemetryMonitorEvaluationFromQueue({
        monitorId: monitorId.toString(),
        projectId: projectId.toString(),
        queuedAt: new Date(),
      }),
    ).resolves.toBeUndefined();

    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockedLogger.warn).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });

  test("configured Metrics monitor still evaluates and hands results to MonitorResourceUtil", async () => {
    const step: MonitorStep = new MonitorStep();
    step.setMetricMonitor({
      ...MonitorStepMetricMonitorUtil.getDefault(),
      rollingTime: RollingTime.Past1Minute,
      metricViewConfig: sampleMetricViewConfig,
    });

    findOneById.mockResolvedValue(
      monitorRead({
        projectId: projectId,
        monitorType: MonitorType.Metrics,
        steps: [step],
      }),
    );

    await processTelemetryMonitorEvaluationFromQueue({
      monitorId: monitorId.toString(),
      projectId: projectId.toString(),
      queuedAt: new Date(),
    });

    expect(metricAggregateBy).toHaveBeenCalledTimes(1);
    expect(monitorResource).toHaveBeenCalledTimes(1);
    expect(mockedLogger.warn).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });

  test.each(SIGNAL_DEFAULT_TYPES)(
    "%s monitor with missing sub-config evaluates using its default config",
    async (monitorType: MonitorType) => {
      findOneById.mockResolvedValue(
        monitorRead({
          projectId: projectId,
          monitorType: monitorType,
          steps: [new MonitorStep()],
        }),
      );

      await processTelemetryMonitorEvaluationFromQueue({
        monitorId: monitorId.toString(),
        projectId: projectId.toString(),
        queuedAt: new Date(),
      });

      expect(monitorResource).toHaveBeenCalledTimes(1);
      expect(mockedLogger.warn).not.toHaveBeenCalled();
      expect(mockedLogger.error).not.toHaveBeenCalled();
    },
  );
});

describe("monitorProfile fallback on missing sub-config", () => {
  test("falls back to the default profile query when profileMonitor config is missing", async () => {
    profileCountBy.mockResolvedValue(new PositiveNumber(7));

    const evaluateUntil: Date = new Date("2026-12-06T07:41:00.000Z");
    const response: ProfileMonitorResponse = await monitorProfile({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
      evaluateUntil,
    });

    expect(response.profileCount).toBe(7);
    expect(response.monitorId).toBe(monitorId);
    expect(response.projectId).toBe(projectId);
    expect(profileCountBy).toHaveBeenCalledTimes(1);

    const passedQuery: Record<string, unknown> = profileCountBy.mock
      .calls[0]![0].query as Record<string, unknown>;
    expect(passedQuery["projectId"]).toBe(projectId);
    expect(passedQuery["startTime"]).toBeInstanceOf(InBetween);
    const window: InBetween<Date> = passedQuery["startTime"] as InBetween<Date>;
    expect(window.endValue).toEqual(evaluateUntil);
    expect(window.endValue.getTime() - window.startValue.getTime()).toBe(
      MonitorStepProfileMonitorUtil.getDefault().lastXSecondsOfProfiles * 1000,
    );
  });

  test("uses the saved profileMonitor config when present", async () => {
    profileCountBy.mockResolvedValue(new PositiveNumber(3));

    const step: MonitorStep = new MonitorStep();
    step.setProfileMonitor({
      ...MonitorStepProfileMonitorUtil.getDefault(),
      lastXSecondsOfProfiles: 600,
    });

    const evaluateUntil: Date = new Date("2026-12-06T07:41:00.000Z");
    const response: ProfileMonitorResponse = await monitorProfile({
      monitorStep: step,
      monitorId,
      projectId,
      evaluateUntil,
    });

    expect(response.profileCount).toBe(3);
    const passedQuery: Record<string, unknown> = profileCountBy.mock
      .calls[0]![0].query as Record<string, unknown>;
    const window: InBetween<Date> = passedQuery["startTime"] as InBetween<Date>;
    expect(window.endValue.getTime() - window.startValue.getTime()).toBe(
      600 * 1000,
    );
  });
});

describe("metric-backed evaluators: direct guard and malformed metricViewConfig safety", () => {
  test.each(METRIC_BACKED_CASES)(
    "$monitorType direct call still throws BadDataException when its sub-config is missing",
    async (item: MetricBackedCase) => {
      await expect(
        item.evaluator({
          monitorStep: new MonitorStep(),
          monitorId,
          projectId,
        }),
      ).rejects.toThrow(BadDataException);
      await expect(
        item.evaluator({
          monitorStep: new MonitorStep(),
          monitorId,
          projectId,
        }),
      ).rejects.toThrow(item.expectedProblem);
    },
  );

  test.each(METRIC_BACKED_CASES)(
    "$monitorType tolerates undefined metricViewConfig without throwing TypeError",
    async (item: MetricBackedCase) => {
      const step: MonitorStep = item.buildConfiguredStep(undefined);

      const response: MetricMonitorResponse = await item.evaluator({
        monitorStep: step,
        monitorId,
        projectId,
      });

      expect(response.metricResult).toEqual([]);
      expect(response.metricViewConfig).toEqual({
        queryConfigs: [],
        formulaConfigs: [],
      });
      expect(metricAggregateBy).not.toHaveBeenCalled();
    },
  );

  test.each(METRIC_BACKED_CASES)(
    "$monitorType tolerates null/partial entries in queryConfigs without throwing TypeError",
    async (item: MetricBackedCase) => {
      const partialViewConfig: MetricsViewConfig = {
        queryConfigs: [
          null as unknown as MetricQueryConfigData,
          {} as MetricQueryConfigData,
        ],
        formulaConfigs: [null as unknown as never],
      };
      const step: MonitorStep = item.buildConfiguredStep(partialViewConfig);

      const response: MetricMonitorResponse = await item.evaluator({
        monitorStep: step,
        monitorId,
        projectId,
      });

      expect(response.metricResult).toHaveLength(1);
      expect(response.metricViewConfig.queryConfigs).toHaveLength(1);
      expect(response.metricViewConfig.formulaConfigs).toEqual([]);
    },
  );
});
