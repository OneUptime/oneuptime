import MonitorStep from "Common/Types/Monitor/MonitorStep";
import { MonitorStepLogMonitorUtil } from "Common/Types/Monitor/MonitorStepLogMonitor";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import Search from "Common/Types/BaseDatabase/Search";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import OneUptimeDate from "Common/Types/Date";
import Includes from "Common/Types/BaseDatabase/Includes";
import { JSONObject } from "Common/Types/JSON";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "Common/Types/Monitor/MonitorStepExceptionMonitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import LogMonitorResponse from "Common/Types/Monitor/LogMonitor/LogMonitorResponse";
import TraceMonitorResponse from "Common/Types/Monitor/TraceMonitor/TraceMonitorResponse";
import ExceptionMonitorResponse, {
  ExceptionLearnedBaseline,
} from "Common/Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import ExceptionLearnedBaselineUtil from "Common/Server/Utils/Monitor/ExceptionLearnedBaseline";
import { afterEach, describe, expect, test, beforeEach } from "@jest/globals";
import {
  RumAlertTemplate,
  getRumAlertTemplateById,
} from "Common/Types/Monitor/RumAlertTemplates";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import SessionReplayBudgetMetricType from "Common/Types/Rum/SessionReplayBudgetMetricType";
import MetricMonitorResponse, {
  VMwareAffectedResource,
  VMwareResourceBreakdown,
} from "Common/Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MetricSeriesResult from "Common/Types/Monitor/MetricMonitor/MetricSeriesResult";
import {
  MonitorStepVMwareMonitorUtil,
  VMwareResourceFilters,
} from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import {
  getVMwareAlertTemplateById,
  VMwareAlertTemplate,
} from "Common/Types/Monitor/VMwareAlertTemplates";

/*
 * Covers the worker-side half of the "log monitors do not work" fix. A
 * telemetry monitor step saved with no sub-config used to make these workers
 * throw "<type> query/config is missing" on every cycle, so the monitor never
 * evaluated. monitorLogs/monitorTrace/monitorException now fall back to the
 * default config instead; monitorMetric deliberately keeps its guard.
 */

// Keep the heavy worker module from touching Redis at import time.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

/*
 * The worker transitively imports MonitorResource -> MonitorCriteriaEvaluator
 * -> VMAPI -> VMRunner, which loads the native `isolated-vm` addon. None of
 * the functions under test evaluate JavaScript expressions, so stub the VM
 * runner out to keep the module importable in a plain jest environment.
 */
jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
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
jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: { aggregateBy: jest.fn(), findBy: jest.fn() },
  };
});
jest.mock("Common/Server/Services/MetricTypeService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

import LogService from "Common/Server/Services/LogService";
import SpanService from "Common/Server/Services/SpanService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import MetricService from "Common/Server/Services/MetricService";
import MetricTypeService from "Common/Server/Services/MetricTypeService";
import {
  GROUPED_READ_ROW_LIMIT,
  monitorLogs,
  monitorTrace,
  monitorException,
  monitorMetric,
  monitorVMware,
} from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";

const logCountBy: jest.Mock = LogService.countBy as unknown as jest.Mock;
const spanCountBy: jest.Mock = SpanService.countBy as unknown as jest.Mock;
const exceptionCountBy: jest.Mock =
  ExceptionInstanceService.countBy as unknown as jest.Mock;
const exceptionFindBy: jest.Mock =
  ExceptionInstanceService.findBy as unknown as jest.Mock;
/*
 * The window's occurrences per fingerprint: what an Exceptions monitor
 * counts, the resolved and archived left out as they are added up (#12264).
 */
const exceptionCountByFingerprint: jest.Mock =
  ExceptionInstanceService.countByFingerprint as unknown as jest.Mock;
const resolvedFingerprints: jest.Mock =
  TelemetryExceptionService.getResolvedOrArchivedFingerprints as unknown as jest.Mock;
const exceptionGroupCountBy: jest.Mock =
  TelemetryExceptionService.countBy as unknown as jest.Mock;
const metricAggregateBy: jest.Mock =
  MetricService.aggregateBy as unknown as jest.Mock;
const metricFindBy: jest.Mock = MetricService.findBy as unknown as jest.Mock;
const metricTypeFindBy: jest.Mock =
  MetricTypeService.findBy as unknown as jest.Mock;

const monitorId: ObjectID = ObjectID.generate();
const projectId: ObjectID = ObjectID.generate();

beforeEach(() => {
  logCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  spanCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  exceptionCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  exceptionFindBy.mockReset().mockResolvedValue([]);
  exceptionCountByFingerprint
    .mockReset()
    .mockResolvedValue(new Map<string, number>());
  resolvedFingerprints.mockReset().mockResolvedValue([]);
  exceptionGroupCountBy.mockReset().mockResolvedValue(new PositiveNumber(0));
  metricAggregateBy.mockReset().mockResolvedValue({ data: [] });
  metricFindBy.mockReset().mockResolvedValue([]);
  metricTypeFindBy.mockReset().mockResolvedValue([]);
});

describe("monitorLogs", () => {
  test("falls back to the default query when logMonitor config is missing", async () => {
    logCountBy.mockResolvedValue(new PositiveNumber(4));

    // new MonitorStep() has every telemetry sub-config undefined.
    const response: LogMonitorResponse = await monitorLogs({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    expect(response.logCount).toBe(4);
    expect(logCountBy).toHaveBeenCalledTimes(1);

    /*
     * The default query is the minimal "recent logs" query: a time window,
     * scoped to the project, with no over-scoping filters.
     */
    const passedQuery: Record<string, unknown> = logCountBy.mock.calls[0]![0]
      .query as Record<string, unknown>;
    expect(passedQuery["time"]).toBeInstanceOf(InBetween);
    expect(passedQuery["projectId"]).toBeDefined();
    expect(passedQuery["primaryEntityId"]).toBeUndefined();
    expect(passedQuery["body"]).toBeUndefined();
  });

  test("uses the saved config when present", async () => {
    logCountBy.mockResolvedValue(new PositiveNumber(1));

    const step: MonitorStep = new MonitorStep();
    step.setLogMonitor({
      ...MonitorStepLogMonitorUtil.getDefault(),
      body: "connection refused",
    });

    await monitorLogs({ monitorStep: step, monitorId, projectId });

    const passedQuery: Record<string, unknown> = logCountBy.mock.calls[0]![0]
      .query as Record<string, unknown>;
    expect(passedQuery["body"]).toBeInstanceOf(Search);
    expect((passedQuery["body"] as Search<string>).value).toBe(
      "connection refused",
    );
  });
});

describe("monitorTrace", () => {
  test("falls back to the default query when traceMonitor config is missing", async () => {
    spanCountBy.mockResolvedValue(new PositiveNumber(2));

    const response: TraceMonitorResponse = await monitorTrace({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    expect(response.spanCount).toBe(2);
    const passedQuery: Record<string, unknown> = spanCountBy.mock.calls[0]![0]
      .query as Record<string, unknown>;
    expect(passedQuery["startTime"]).toBeInstanceOf(InBetween);
  });
});

describe("where a log or span check says its window ended", () => {
  const heldBack: Date = new Date("2026-11-02T09:40:00.000Z");

  const lastCallOf: (count: unknown) => JSONObject = (
    count: unknown,
  ): JSONObject => {
    const calls: Array<Array<JSONObject>> = (count as jest.Mock).mock
      .calls as Array<Array<JSONObject>>;

    return calls[calls.length - 1]![0]!;
  };

  test("a log check held back by the ingest queue says where to", async () => {
    const response: LogMonitorResponse = await monitorLogs({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
      evaluateUntil: heldBack,
    });

    expect(response.evaluatedUntil).toBe(heldBack);
  });

  test("a span check held back by the ingest queue says where to", async () => {
    const response: TraceMonitorResponse = await monitorTrace({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
      evaluateUntil: heldBack,
    });

    expect(response.evaluatedUntil).toBe(heldBack);
  });

  test("the window a log check counts is the one it says", async () => {
    const response: LogMonitorResponse = await monitorLogs({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    const counted: JSONObject = lastCallOf(LogService.countBy);

    expect((counted["query"] as { time: InBetween<Date> }).time.endValue).toBe(
      response.evaluatedUntil,
    );
  });

  test("the window a span check counts is the one it says", async () => {
    const response: TraceMonitorResponse = await monitorTrace({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    const counted: JSONObject = lastCallOf(SpanService.countBy);

    expect(
      (counted["query"] as { startTime: InBetween<Date> }).startTime.endValue,
    ).toBe(response.evaluatedUntil);
  });
});

// The window's occurrences per fingerprint, as ClickHouse counts them.
function windowCountsOf(counts: Record<string, number>): Map<string, number> {
  return new Map<string, number>(Object.entries(counts));
}

// What the check counted: the query of its one read of the window.
function countedQuery(): Record<string, unknown> {
  return exceptionCountByFingerprint.mock.calls[0]![0].query as Record<
    string,
    unknown
  >;
}

describe("monitorException", () => {
  test("falls back to the default query when exceptionMonitor config is missing", async () => {
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-a": 2, "fp-b": 1 }),
    );

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(3);
    expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(1);
    expect(exceptionCountByFingerprint.mock.calls[0]![0].props).toEqual({
      isRoot: true,
    });
    expect(exceptionCountBy).not.toHaveBeenCalled();
  });

  /*
   * #12264: a project with thousands of resolved exceptions made every
   * check's read carry them all - past ~1,790, longer than ClickHouse takes
   * a parameter, and every check failed. They are left out as the window's
   * counts are added up; the read names none of them.
   */
  test("the resolved and archived are left out of what it counts, and the read names none of them", async () => {
    const resolved: Array<string> = Array.from(
      { length: 6000 },
      (_: unknown, index: number): string => {
        return `resolved-${index}`;
      },
    );
    resolvedFingerprints.mockResolvedValue(resolved);
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-open": 4, "resolved-17": 9, "resolved-5999": 2 }),
    );

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(4);
    expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(1);
    expect("fingerprint" in countedQuery()).toBe(false);
    expect(JSON.stringify(countedQuery())).not.toContain("resolved-");
  });

  test("a window of nothing but resolved exceptions counts none", async () => {
    resolvedFingerprints.mockResolvedValue(["resolved-1"]);
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "resolved-1": 12 }),
    );

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(0);
  });

  test("a monitor that counts the resolved and archived too counts them, and looks none up", async () => {
    resolvedFingerprints.mockResolvedValue(["resolved-1"]);
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "resolved-1": 12, "fp-open": 1 }),
    );

    const step: MonitorStep = new MonitorStep();
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      includeResolved: true,
      includeArchived: true,
    });

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: step,
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(13);
    expect(resolvedFingerprints).not.toHaveBeenCalled();
  });

  /*
   * A read the time limit stops fails the check - it is not judged - as a
   * grouped read broken off never answers with counts to trust.
   */
  test("a read of the window that fails fails the check", async () => {
    exceptionCountByFingerprint.mockRejectedValue(new Error("timed out"));

    await expect(
      monitorException({
        monitorStep: new MonitorStep(),
        monitorId,
        projectId,
      }),
    ).rejects.toThrow("timed out");
  });

  test("counts only the selected environment and keeps it on the view-exceptions query", async () => {
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-a": 2 }),
    );

    const step: MonitorStep = new MonitorStep();
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      environments: ["production"],
    });

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: step,
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(2);

    const countQuery: Record<string, unknown> = countedQuery();
    expect(countQuery["environment"]).toBeInstanceOf(Includes);
    expect((countQuery["environment"] as Includes).values).toEqual([
      "production",
    ]);

    // The query persisted for the incident / alert "view exceptions" link.
    expect(
      (response.exceptionQuery as unknown as JSONObject)["environment"],
    ).toEqual({ _type: "Includes", value: ["production"] });
  });

  test("combines the environment with every other filter and the resolved/archived exclusion", async () => {
    resolvedFingerprints.mockResolvedValue(["resolved-fingerprint"]);
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-a": 2, "resolved-fingerprint": 5 }),
    );

    const serviceId: ObjectID = ObjectID.generate();
    const step: MonitorStep = new MonitorStep();
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      telemetryServiceIds: [serviceId],
      entityKeys: ["host-1"],
      environments: ["production", "staging"],
      exceptionTypes: ["TypeError"],
      message: "boom",
      lastXSecondsOfExceptions: 300,
    });

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: step,
      monitorId,
      projectId,
    });

    const countQuery: Record<string, unknown> = countedQuery();

    expect(countQuery["projectId"]).toBe(projectId);
    expect(countQuery["primaryEntityId"]).toBeInstanceOf(Includes);
    expect(countQuery["entityKeys"]).toBeInstanceOf(Includes);
    expect((countQuery["environment"] as Includes).values).toEqual([
      "production",
      "staging",
    ]);
    expect((countQuery["exceptionType"] as Includes).values).toEqual([
      "TypeError",
    ]);
    expect((countQuery["message"] as Search<string>).value).toBe("boom");
    expect(countQuery["time"]).toBeInstanceOf(InBetween);
    // Left out as the counts are added up, not sent (#12264).
    expect(countQuery["fingerprint"]).toBeUndefined();
    expect(response.exceptionCount).toBe(2);

    /*
     * The resolved/archived lookup is per exception group, which spans
     * environments, so it is not narrowed by environment.
     */
    expect(resolvedFingerprints).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: projectId,
        telemetryServiceIds: [serviceId],
      }),
    );

    const exceptionQuery: JSONObject =
      response.exceptionQuery as unknown as JSONObject;
    expect(exceptionQuery["environment"]).toEqual({
      _type: "Includes",
      value: ["production", "staging"],
    });
    expect(exceptionQuery["fingerprint"]).toBeUndefined();
  });

  test("leaves every environment in scope when none is selected", async () => {
    const step: MonitorStep = new MonitorStep();
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      environments: [],
    });

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: step,
      monitorId,
      projectId,
    });

    const countQuery: Record<string, unknown> = countedQuery();
    expect(countQuery["environment"]).toBeUndefined();
    expect(
      (response.exceptionQuery as unknown as JSONObject)["environment"],
    ).toBeUndefined();
  });

  test("applies environments on a step saved and reloaded as JSON", async () => {
    const step: MonitorStep = new MonitorStep();
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      environments: ["staging"],
    });

    // What the monitor row stores and the worker reads back.
    const reloaded: MonitorStep = MonitorStep.fromJSON(
      JSON.parse(JSON.stringify(step.toJSON())) as JSONObject,
    );

    await monitorException({ monitorStep: reloaded, monitorId, projectId });

    const countQuery: Record<string, unknown> = countedQuery();
    expect((countQuery["environment"] as Includes).values).toEqual(["staging"]);
  });

  test("applies an environment an API caller sent as a bare string", async () => {
    const step: MonitorStep = new MonitorStep();
    step.setExceptionMonitor(MonitorStepExceptionMonitorUtil.getDefault());

    const json: JSONObject = JSON.parse(
      JSON.stringify(step.toJSON()),
    ) as JSONObject;
    const exceptionMonitorJson: JSONObject = (json["value"] as JSONObject)[
      "exceptionMonitor"
    ] as JSONObject;
    expect(exceptionMonitorJson).toBeDefined();
    exceptionMonitorJson["environments"] = "production";

    await monitorException({
      monitorStep: MonitorStep.fromJSON(json),
      monitorId,
      projectId,
    });

    const countQuery: Record<string, unknown> = countedQuery();
    expect((countQuery["environment"] as Includes).values).toEqual([
      "production",
    ]);
  });
});

/*
 * New and regressed exceptions, as the worker reads them for an Exceptions
 * monitor whose criteria check them. The groups are counted in Postgres;
 * an infrastructure entity is a property of each occurrence, so a monitor
 * scoped to entities counts them among the groups of the window's
 * occurrences from those entities, read from ClickHouse first. A monitor
 * without the filter reads what it always did.
 */
describe("monitorException's learned baseline", () => {
  const baseline: ExceptionLearnedBaseline = {
    windowDays: 14,
    windowSeconds: 900,
    weeksOfHistory: 2,
    sampleCount: 8,
    mean: 5,
    stddev: 2.5,
    median: 5,
    madSigma: 2.5,
    minObserved: 3,
    maxObserved: 7,
  };

  function spikeStep(): MonitorStep {
    const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
      monitorType: MonitorType.Exceptions,
      monitorName: "Checkout",
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
    });
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data = {
      ...instance.data!,
      filters: [
        {
          checkOn: CheckOn.ExceptionCount,
          filterType: FilterType.AnomalouslyHigh,
          value: undefined,
        },
      ],
    };
    const criteria: MonitorCriteria = new MonitorCriteria();
    criteria.data = { monitorCriteriaInstanceArray: [instance] };
    step.setMonitorCriteria(criteria);
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      lastXSecondsOfExceptions: 900,
    });
    return step;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a spike rule reads its baseline, over the check's window and its own query, and it reaches the response", async () => {
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-a": 40, "resolved-one": 3 }),
    );
    resolvedFingerprints.mockResolvedValue(["resolved-one"]);

    const read: jest.SpyInstance = jest
      .spyOn(ExceptionLearnedBaselineUtil, "read")
      .mockResolvedValue(baseline);

    const evaluateUntil: Date = new Date("2026-11-02T09:40:00.000Z");

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: spikeStep(),
      monitorId,
      projectId,
      evaluateUntil,
    });

    expect(response.exceptionCount).toBe(40);
    expect(response.exceptionLearnedBaselines).toEqual([baseline]);
    expect(read).toHaveBeenCalledTimes(1);

    const asked: Parameters<typeof ExceptionLearnedBaselineUtil.read>[0] =
      read.mock.calls[0]![0];

    expect(asked.windowEnd).toBe(evaluateUntil);
    expect(asked.windowStart).toEqual(new Date("2026-11-02T09:25:00.000Z"));
    expect(asked.windowSeconds).toBe(900);
    expect(asked.windowDays).toBe(14);
    // The check's own query; what it leaves out goes with it (#12264).
    expect(asked.countQuery).toBe(countedQuery());
    expect(asked.countQuery.fingerprint).toBeUndefined();
    expect(asked.excluded!.has("resolved-one")).toBe(true);
    // The count, and nothing over the day before.
    expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(1);
    expect(exceptionCountBy).not.toHaveBeenCalled();
  });

  test("a plain count reads no baseline, and carries none", async () => {
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-a": 3 }),
    );

    const read: jest.SpyInstance = jest.spyOn(
      ExceptionLearnedBaselineUtil,
      "read",
    );

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: new MonitorStep(),
      monitorId,
      projectId,
    });

    expect(read).not.toHaveBeenCalled();
    expect(response.exceptionLearnedBaselines).toBeUndefined();
  });

  test("a baseline that cannot be read leaves the check standing, with the count", async () => {
    exceptionCountByFingerprint.mockResolvedValue(
      windowCountsOf({ "fp-a": 40 }),
    );
    jest
      .spyOn(ExceptionLearnedBaselineUtil, "read")
      .mockRejectedValue(new Error("timed out"));

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: spikeStep(),
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(40);
    expect(response.exceptionLearnedBaselines).toBeUndefined();
  });
});

describe("monitorException's new and regressed exceptions", () => {
  // An Exceptions monitor step whose criteria check these.
  function stepCheckingOn(
    checkOns: Array<CheckOn>,
    config: Partial<MonitorStepExceptionMonitor>,
  ): MonitorStep {
    const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
      monitorType: MonitorType.Exceptions,
      monitorName: "Checkout",
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
    });
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data = {
      ...instance.data!,
      filters: checkOns.map((checkOn: CheckOn) => {
        return { checkOn, filterType: FilterType.GreaterThan, value: 0 };
      }),
    };
    const criteria: MonitorCriteria = new MonitorCriteria();
    criteria.data = { monitorCriteriaInstanceArray: [instance] };
    step.setMonitorCriteria(criteria);
    step.setExceptionMonitor({
      ...MonitorStepExceptionMonitorUtil.getDefault(),
      lastXSecondsOfExceptions: 600,
      ...config,
    });
    return step;
  }

  // The window's occurrences from the entities: one each of these fingerprints.
  function fingerprintCounts(fingerprints: Array<string>): Map<string, number> {
    return new Map<string, number>(
      fingerprints.map((fingerprint: string): [string, number] => {
        return [fingerprint, 1];
      }),
    );
  }

  function groupQueries(): Array<Record<string, unknown>> {
    return exceptionGroupCountBy.mock.calls.map(
      (call: Array<unknown>): Record<string, unknown> => {
        return (call[0] as { query: Record<string, unknown> }).query;
      },
    );
  }

  test("without an entity filter, the groups are counted as before and no occurrence is read for them", async () => {
    exceptionGroupCountBy
      .mockResolvedValueOnce(new PositiveNumber(3))
      .mockResolvedValueOnce(new PositiveNumber(1));

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: stepCheckingOn(
        [CheckOn.NewExceptionCount, CheckOn.RegressedExceptionCount],
        { entityKeys: [] },
      ),
      monitorId,
      projectId,
    });

    expect(response.newExceptionCount).toBe(3);
    expect(response.regressedExceptionCount).toBe(1);
    expect(exceptionFindBy).not.toHaveBeenCalled();
    // The window, read once: for the count alone.
    expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(1);
    expect(groupQueries()).toHaveLength(2);

    for (const query of groupQueries()) {
      expect(query["projectId"]).toBe(projectId);
      expect("fingerprint" in query).toBe(false);
    }
  });

  test("with an entity filter, they are counted among the groups of the window's occurrences from those entities", async () => {
    resolvedFingerprints.mockResolvedValue(["resolved-fingerprint"]);
    exceptionCountByFingerprint.mockResolvedValue(
      fingerprintCounts(["fp-2", "resolved-fingerprint", "fp-1"]),
    );
    exceptionGroupCountBy
      .mockResolvedValueOnce(new PositiveNumber(2))
      .mockResolvedValueOnce(new PositiveNumber(1));

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: stepCheckingOn(
        [CheckOn.NewExceptionCount, CheckOn.RegressedExceptionCount],
        { entityKeys: ["host:web-1"], environments: ["production"] },
      ),
      monitorId,
      projectId,
    });

    expect(response.exceptionCount).toBe(2);
    expect(response.newExceptionCount).toBe(2);
    expect(response.regressedExceptionCount).toBe(1);

    // One read of the window's occurrences: the count's, its fingerprints with it.
    expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(1);
    expect(exceptionFindBy).not.toHaveBeenCalled();
    const readQuery: Record<string, unknown> = countedQuery();

    expect(readQuery["projectId"]).toBe(projectId);
    expect((readQuery["entityKeys"] as Includes).values).toEqual([
      "host:web-1",
    ]);
    expect((readQuery["environment"] as Includes).values).toEqual([
      "production",
    ]);
    expect(readQuery["fingerprint"]).toBeUndefined();
    expect(readQuery["time"]).toBeInstanceOf(InBetween);

    // Both group counts keep to those fingerprints, the resolved one left out.
    expect(groupQueries()).toHaveLength(2);

    for (const query of groupQueries()) {
      expect((query["fingerprint"] as Includes).values).toEqual([
        "fp-1",
        "fp-2",
      ]);
    }
  });

  /*
   * REGRESSION: the measures read the clock again for their window, so when
   * a millisecond passed after the count's own read, the occurrences they
   * grouped were not the ones counted (a 1 ms race seen on 2026-11-01). Here
   * every clock read is a millisecond later than the one before. Now the
   * fingerprints are the count's own read: one read, one instant.
   */
  test("the count and the occurrences it groups are read for one instant, however the clock moves between them", async () => {
    let reads: number = 0;
    const clock: jest.SpiedFunction<typeof OneUptimeDate.getCurrentDate> = jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockImplementation(() => {
        reads++;
        return new Date(Date.UTC(2026, 10, 1, 12, 0, 0) + reads);
      });

    try {
      exceptionCountByFingerprint.mockResolvedValue(
        fingerprintCounts(["fp-1"]),
      );
      exceptionGroupCountBy.mockResolvedValue(new PositiveNumber(1));

      await monitorException({
        monitorStep: stepCheckingOn([CheckOn.NewExceptionCount], {
          entityKeys: ["host:web-1"],
        }),
        monitorId,
        projectId,
      });

      expect(reads).toBeGreaterThan(0);
      expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(1);
      expect(exceptionFindBy).not.toHaveBeenCalled();
      expect((groupQueries()[0]!["fingerprint"] as Includes).values).toEqual([
        "fp-1",
      ]);
    } finally {
      clock.mockRestore();
    }
  });

  test("with an entity filter and no occurrence from those entities, none are new or regressed, and no group is read", async () => {
    exceptionCountByFingerprint.mockResolvedValue(new Map<string, number>());

    const response: ExceptionMonitorResponse = await monitorException({
      monitorStep: stepCheckingOn(
        [CheckOn.NewExceptionCount, CheckOn.RegressedExceptionCount],
        { entityKeys: ["host:web-1"] },
      ),
      monitorId,
      projectId,
    });

    expect(response.newExceptionCount).toBe(0);
    expect(response.regressedExceptionCount).toBe(0);
    expect(exceptionGroupCountBy).not.toHaveBeenCalled();
  });

  test("a monitor that only counts reads no groups and no fingerprints, entity filter or not", async () => {
    for (const entityKeys of [[], ["host:web-1"]]) {
      await monitorException({
        monitorStep: stepCheckingOn([CheckOn.ExceptionCount], { entityKeys }),
        monitorId,
        projectId,
      });
    }

    expect(exceptionFindBy).not.toHaveBeenCalled();
    expect(exceptionGroupCountBy).not.toHaveBeenCalled();
    // One read a check: the count's.
    expect(exceptionCountByFingerprint).toHaveBeenCalledTimes(2);
  });

  test("a step saved and reloaded as JSON keeps its entities for them", async () => {
    exceptionCountByFingerprint.mockResolvedValue(fingerprintCounts(["fp-1"]));

    const reloaded: MonitorStep = MonitorStep.fromJSON(
      JSON.parse(
        JSON.stringify(
          stepCheckingOn([CheckOn.NewExceptionCount], {
            entityKeys: ["pod:checkout-7"],
          }).toJSON(),
        ),
      ) as JSONObject,
    );

    await monitorException({ monitorStep: reloaded, monitorId, projectId });

    expect((countedQuery()["entityKeys"] as Includes).values).toEqual([
      "pod:checkout-7",
    ]);
    expect((groupQueries()[0]!["fingerprint"] as Includes).values).toEqual([
      "fp-1",
    ]);
  });
});

describe("monitorMetric", () => {
  test("still throws when metricMonitor config is missing (guard preserved)", async () => {
    await expect(
      monitorMetric({
        monitorStep: new MonitorStep(),
        monitorId,
        projectId,
      }),
    ).rejects.toThrow("Metric config is missing");
  });

  test("scopes a recommendation-created RUM metric query to its application id", async () => {
    const rumApplicationId: ObjectID = ObjectID.generate();
    const template: RumAlertTemplate | undefined =
      getRumAlertTemplateById("rum-poor-lcp");

    expect(template).toBeDefined();

    const step: MonitorStep = template!.getMonitorStep({
      rumApplicationId: rumApplicationId.toString(),
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
      monitorName: "Storefront",
    });

    await monitorMetric({ monitorStep: step, monitorId, projectId });

    expect(metricAggregateBy).toHaveBeenCalledTimes(1);

    const query: Record<string, unknown> = metricAggregateBy.mock.calls[0]![0]
      .query as Record<string, unknown>;
    const primaryEntityId: Includes = query["primaryEntityId"] as Includes;

    expect(primaryEntityId).toBeInstanceOf(Includes);
    expect(
      (primaryEntityId.values as Array<string | ObjectID | number>).map(
        (id: string | ObjectID | number) => {
          return id.toString();
        },
      ),
    ).toEqual([rumApplicationId.toString()]);
    expect(query["projectId"]).toBe(projectId);
    expect(query["name"]).toBe("web_vital.lcp");
  });

  /*
   * The session replay budget templates read a series the budget sweep posts
   * under EVERY recording application's id - the project's daily value is the
   * same row repeated per application. Only the application scope keeps one
   * application's monitor on its own rows, and only the Max over a
   * fifteen-minute window (three of the sweep's five-minute points) keeps
   * one late sweep from emptying the window and resolving a spent budget.
   */
  test.each([
    {
      templateId: "rum-session-replay-daily-budget-nearly-spent",
      metricName: SessionReplayBudgetMetricType.ProjectDailyUsedPercent,
    },
    {
      templateId: "rum-session-replay-daily-budget-spent",
      metricName: SessionReplayBudgetMetricType.ProjectDailyUsedPercent,
    },
    {
      templateId: "rum-session-replay-monthly-budget-nearly-spent",
      metricName: SessionReplayBudgetMetricType.ApplicationMonthlyUsedPercent,
    },
    {
      templateId: "rum-session-replay-monthly-budget-spent",
      metricName: SessionReplayBudgetMetricType.ApplicationMonthlyUsedPercent,
    },
  ])(
    "scopes the $templateId query to its application, by exact name, as the Max over fifteen minutes",
    async (item: {
      templateId: string;
      metricName: SessionReplayBudgetMetricType;
    }) => {
      const rumApplicationId: ObjectID = ObjectID.generate();
      const template: RumAlertTemplate | undefined = getRumAlertTemplateById(
        item.templateId,
      );

      expect(template).toBeDefined();

      const step: MonitorStep = template!.getMonitorStep({
        rumApplicationId: rumApplicationId.toString(),
        onlineMonitorStatusId: ObjectID.generate(),
        offlineMonitorStatusId: ObjectID.generate(),
        defaultIncidentSeverityId: ObjectID.generate(),
        defaultAlertSeverityId: ObjectID.generate(),
        monitorName: "Storefront",
      });

      await monitorMetric({ monitorStep: step, monitorId, projectId });

      expect(metricAggregateBy).toHaveBeenCalledTimes(1);

      const aggregateArgs: {
        query: Record<string, unknown>;
        aggregationType: MetricsAggregationType;
        startTimestamp: Date;
        endTimestamp: Date;
        groupByAttributeKeys?: Array<string> | undefined;
      } = metricAggregateBy.mock.calls[0]![0];
      const query: Record<string, unknown> = aggregateArgs.query;
      const primaryEntityId: Includes = query["primaryEntityId"] as Includes;

      expect(primaryEntityId).toBeInstanceOf(Includes);
      expect(
        (primaryEntityId.values as Array<string | ObjectID | number>).map(
          (id: string | ObjectID | number) => {
            return id.toString();
          },
        ),
      ).toEqual([rumApplicationId.toString()]);
      expect(query["projectId"]).toBe(projectId);
      expect(query["name"]).toBe(item.metricName);
      // Scoped by the application id alone, never by an attribute filter.
      expect(query["attributes"]).toBeUndefined();

      expect(aggregateArgs.aggregationType).toBe(MetricsAggregationType.Max);
      expect(aggregateArgs.groupByAttributeKeys).toBeUndefined();

      const window: InBetween<Date> = query["time"] as InBetween<Date>;

      expect(window).toBeInstanceOf(InBetween);
      expect(window.endValue.getTime() - window.startValue.getTime()).toBe(
        15 * 60 * 1000,
      );
      expect(
        aggregateArgs.endTimestamp.getTime() -
          aggregateArgs.startTimestamp.getTime(),
      ).toBe(15 * 60 * 1000);
    },
  );

  test("keeps legacy generic metric monitors project-wide when no scope is configured", async () => {
    const step: MonitorStep = new MonitorStep();
    step.setMetricMonitor({
      rollingTime: RollingTime.Past5Minutes,
      metricViewConfig: {
        queryConfigs: [
          {
            metricAliasData: {
              metricVariable: "latency",
              title: "Latency",
              description: "Latency",
              legend: "Latency",
              legendUnit: "ms",
            },
            metricQueryData: {
              filterData: {
                metricName: "custom.latency",
                attributes: {},
                aggegationType: MetricsAggregationType.Avg,
                aggregateBy: {},
              },
            },
          },
        ],
        formulaConfigs: [],
      },
    });

    await monitorMetric({ monitorStep: step, monitorId, projectId });

    const query: Record<string, unknown> = metricAggregateBy.mock.calls[0]![0]
      .query as Record<string, unknown>;

    expect(query["primaryEntityId"]).toBeUndefined();
  });
});

/*
 * monitorVMware: the worker half of the VMware monitor. The OpenTelemetry
 * Collector `vcenter` receiver stamps a vSphere object's identity as OTel
 * RESOURCE attributes, stored `resource.`-prefixed in ClickHouse, so every
 * scoping key the worker adds must carry that prefix — and the vCenter
 * scope (`resource.vmware.vcenter.name`) must be on EVERY query, or two
 * vCenters that both have a host called `esx-01` bleed into each other's
 * monitors.
 */
describe("monitorVMware", () => {
  function vmwareTemplateStep(templateId: string): MonitorStep {
    const template: VMwareAlertTemplate | undefined =
      getVMwareAlertTemplateById(templateId);

    expect(template).toBeDefined();

    return template!.getMonitorStep({
      vcenterIdentifier: "vcsa-prod",
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
      monitorName: "vCenter Prod",
    });
  }

  function ungroupedVMwareStep(
    resourceFilters: VMwareResourceFilters,
  ): MonitorStep {
    const step: MonitorStep = new MonitorStep();
    step.setVMwareMonitor({
      ...MonitorStepVMwareMonitorUtil.getDefault(),
      vcenterIdentifier: "vcsa-prod",
      resourceFilters: resourceFilters,
      rollingTime: RollingTime.Past5Minutes,
      metricViewConfig: {
        queryConfigs: [
          {
            metricAliasData: {
              metricVariable: "host_cpu",
              title: "Host CPU",
              description: "Host CPU",
              legend: "Host CPU",
              legendUnit: "%",
            },
            metricQueryData: {
              filterData: {
                metricName: "vcenter.host.cpu.utilization",
                attributes: { power_state: "on" },
                aggegationType: MetricsAggregationType.Avg,
                aggregateBy: {},
              },
            },
          },
        ],
        formulaConfigs: [],
      },
    });
    return step;
  }

  test("throws when the vmwareMonitor config is missing (guard preserved)", async () => {
    await expect(
      monitorVMware({
        monitorStep: new MonitorStep(),
        monitorId,
        projectId,
      }),
    ).rejects.toThrow("VMware monitor config is missing");
  });

  test("always scopes the query to the vCenter and keeps the user's datapoint filters", async () => {
    await monitorVMware({
      monitorStep: ungroupedVMwareStep({}),
      monitorId,
      projectId,
    });

    // Ungrouped: aggregateBy runs once, and it must fail loud on timeout.
    expect(metricAggregateBy).toHaveBeenCalledTimes(1);
    const aggregateCall: Record<string, unknown> = metricAggregateBy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(aggregateCall["timeoutOverflowMode"]).toBe("throw");

    const query: Record<string, unknown> = aggregateCall["query"] as Record<
      string,
      unknown
    >;
    expect(query["projectId"]).toBe(projectId);
    expect(query["name"]).toBe("vcenter.host.cpu.utilization");
    expect(query["time"]).toBeInstanceOf(InBetween);
    expect(query["attributes"]).toEqual({
      power_state: "on",
      "resource.vmware.vcenter.name": "vcsa-prod",
    });

    // The raw breakdown fetch runs against the very same scoped query.
    expect(metricFindBy).toHaveBeenCalledTimes(1);
    const breakdownCall: Record<string, unknown> = metricFindBy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(breakdownCall["limit"]).toBe(100);
    expect(
      (breakdownCall["query"] as Record<string, unknown>)["attributes"],
    ).toEqual({
      power_state: "on",
      "resource.vmware.vcenter.name": "vcsa-prod",
    });
  });

  test("maps every resource filter to its resource.vcenter.* equality", async () => {
    await monitorVMware({
      monitorStep: ungroupedVMwareStep({
        datacenterName: "DC1",
        clusterName: "prod-cluster",
        hostName: "esx-01",
        vmName: "db-01",
        datastoreName: "vsan-ds-01",
        resourcePoolPath: "/DC1/host/prod-cluster/Resources/batch",
      }),
      monitorId,
      projectId,
    });

    const query: Record<string, unknown> = metricAggregateBy.mock.calls[0]![0]
      .query as Record<string, unknown>;

    expect(query["attributes"]).toEqual({
      power_state: "on",
      "resource.vmware.vcenter.name": "vcsa-prod",
      "resource.vcenter.datacenter.name": "DC1",
      "resource.vcenter.cluster.name": "prod-cluster",
      "resource.vcenter.host.name": "esx-01",
      "resource.vcenter.vm.name": "db-01",
      "resource.vcenter.datastore.name": "vsan-ds-01",
      "resource.vcenter.resource_pool.inventory_path":
        "/DC1/host/prod-cluster/Resources/batch",
    });

    // Nothing Proxmox-shaped (bare `pve.*` / `id` datapoint labels) leaks in.
    for (const key of Object.keys(
      query["attributes"] as Record<string, unknown>,
    )) {
      expect(key.startsWith("pve.")).toBe(false);
      expect(key).not.toBe("id");
    }
  });

  test("ignores blank and non-string resource filters instead of throwing", async () => {
    await monitorVMware({
      monitorStep: ungroupedVMwareStep({
        hostName: "   ",
        clusterName: "  prod-cluster ",
        // Step JSON is not schema-checked: a number must not become a filter.
        vmName: 42 as unknown as string,
      }),
      monitorId,
      projectId,
    });

    const query: Record<string, unknown> = metricAggregateBy.mock.calls[0]![0]
      .query as Record<string, unknown>;

    expect(query["attributes"]).toEqual({
      power_state: "on",
      "resource.vmware.vcenter.name": "vcsa-prod",
      "resource.vcenter.cluster.name": "prod-cluster",
    });
  });

  test("a shipped template groups by the object's resource attribute and takes the grouped path", async () => {
    // The grouped read: a row per host and minute, grouped in SQL.
    metricAggregateBy.mockResolvedValue({
      data: [
        {
          timestamp: new Date(),
          value: 97.25,
          attributes: { "resource.vcenter.host.name": "esx-02" },
        },
        {
          timestamp: new Date(),
          value: 27.5,
          attributes: { "resource.vcenter.host.name": "esx-01" },
        },
      ],
    });
    // The breakdown's scan of raw rows (limit 100).
    metricFindBy.mockResolvedValue([
      {
        time: new Date(),
        value: 97.25,
        attributes: {
          "resource.vmware.vcenter.name": "vcsa-prod",
          "resource.vcenter.datacenter.name": "DC1",
          "resource.vcenter.cluster.name": "prod-cluster",
          "resource.vcenter.host.name": "esx-02",
        },
      },
      {
        time: new Date(),
        value: 42.5,
        attributes: {
          "resource.vmware.vcenter.name": "vcsa-prod",
          "resource.vcenter.datacenter.name": "DC1",
          "resource.vcenter.cluster.name": "prod-cluster",
          "resource.vcenter.host.name": "esx-01",
        },
      },
      // Same host seen twice: the breakdown keeps the highest and the lowest.
      {
        time: new Date(),
        value: 12.5,
        attributes: {
          "resource.vmware.vcenter.name": "vcsa-prod",
          "resource.vcenter.datacenter.name": "DC1",
          "resource.vcenter.cluster.name": "prod-cluster",
          "resource.vcenter.host.name": "esx-01",
        },
      },
    ]);

    const response: MetricMonitorResponse = await monitorVMware({
      monitorStep: vmwareTemplateStep("vmware-host-cpu-saturation"),
      monitorId,
      projectId,
    });

    /*
     * Grouped: one SQL aggregate, GROUP BY the host's name, up to the
     * grouped read's limit (#5281) - never raw rows aggregated in the
     * worker, which were cut at 10,000 rows.
     */
    expect(metricAggregateBy).toHaveBeenCalledTimes(1);
    const aggregate: Record<string, unknown> = metricAggregateBy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(aggregate["groupByAttributeKeys"]).toEqual([
      "resource.vcenter.host.name",
    ]);
    expect(aggregate["limit"]).toBe(GROUPED_READ_ROW_LIMIT);
    expect(aggregate["timeoutOverflowMode"]).toBe("throw");
    // The raw rows feed only the breakdown (limit 100).
    expect(metricFindBy).toHaveBeenCalledTimes(1);
    expect(
      (metricFindBy.mock.calls[0]![0] as Record<string, unknown>)["limit"],
    ).toBe(100);

    for (const call of [
      ...metricAggregateBy.mock.calls,
      ...metricFindBy.mock.calls,
    ]) {
      const query: Record<string, unknown> = (
        call[0] as Record<string, unknown>
      )["query"] as Record<string, unknown>;
      expect(
        (query["attributes"] as Record<string, string>)[
          "resource.vmware.vcenter.name"
        ],
      ).toBe("vcsa-prod");
    }

    expect(response.seriesBreakdown).toBeDefined();
    expect(
      response
        .seriesBreakdown!.map((series: MetricSeriesResult) => {
          return series.labels["resource.vcenter.host.name"];
        })
        .sort(),
    ).toEqual(["esx-01", "esx-02"]);

    // One breakdown per query; the legacy single field is no longer written.
    expect(response.vmwareResourceBreakdown).toBeUndefined();
    expect(response.vmwareResourceBreakdowns).toHaveLength(1);

    const breakdown: VMwareResourceBreakdown | undefined =
      response.vmwareResourceBreakdowns![0];
    expect(breakdown).toBeDefined();
    expect(breakdown!.vcenterName).toBe("vcsa-prod");
    expect(breakdown!.metricName).toBe("vcenter.host.cpu.utilization");
    // Friendly name comes from the VMware catalog.
    expect(breakdown!.metricFriendlyName).toBe("Host CPU Utilization");
    expect(
      breakdown!.affectedResources
        .map((resource: VMwareAffectedResource) => {
          return `${resource.hostName}=${resource.lowestMetricValue}..${resource.metricValue}`;
        })
        .sort(),
    ).toEqual(["esx-01=12.5..42.5", "esx-02=97.25..97.25"]);
    expect(breakdown!.affectedResources[0]!.datacenterName).toBe("DC1");
    expect(breakdown!.affectedResources[0]!.clusterName).toBe("prod-cluster");
    expect(response.proxmoxResourceBreakdown).toBeUndefined();
    expect(response.proxmoxResourceBreakdowns).toBeUndefined();
  });

  test("folds a VM template's identity into the VM fields of the breakdown", async () => {
    metricFindBy.mockResolvedValue([
      {
        time: new Date(),
        value: 1073741824,
        attributes: {
          "resource.vcenter.datacenter.name": "DC1",
          "resource.vcenter.host.name": "esx-01",
          "resource.vcenter.vm_template.name": "ubuntu-golden",
          "resource.vcenter.vm_template.id": "5029abcd-tmpl",
        },
      },
    ]);

    const response: MetricMonitorResponse = await monitorVMware({
      monitorStep: ungroupedVMwareStep({}),
      monitorId,
      projectId,
    });

    expect(response.vmwareResourceBreakdowns![0]!.affectedResources).toEqual([
      {
        datacenterName: "DC1",
        clusterName: undefined,
        hostName: "esx-01",
        vmName: "ubuntu-golden",
        vmId: "5029abcd-tmpl",
        datastoreName: undefined,
        resourcePoolName: undefined,
        resourcePoolPath: undefined,
        metricValue: 1073741824,
        lowestMetricValue: 1073741824,
      },
    ]);
  });

  test("a failed breakdown fetch is logged and never fails the evaluation", async () => {
    metricFindBy.mockRejectedValue(new Error("ClickHouse timeout"));

    const response: MetricMonitorResponse = await monitorVMware({
      monitorStep: ungroupedVMwareStep({}),
      monitorId,
      projectId,
    });

    expect(metricAggregateBy).toHaveBeenCalledTimes(1);
    expect(response.vmwareResourceBreakdowns).toBeUndefined();
    expect(response.vmwareResourceBreakdown).toBeUndefined();
    expect(response.metricResult).toHaveLength(1);
    expect(response.monitorId).toBe(monitorId);
  });
});
