/*
 * MonitorResource reaches the native isolated-vm addon through the criteria
 * evaluator's sandbox runner. Nothing here runs a sandbox, and the prebuilt
 * binary cannot always dlopen in the test environment.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import MonitorResourceUtil from "../../../../Server/Utils/Monitor/MonitorResource";
import MonitorIncident from "../../../../Server/Utils/Monitor/MonitorIncident";
import MonitorAlert from "../../../../Server/Utils/Monitor/MonitorAlert";
import MonitorLogUtil from "../../../../Server/Utils/Monitor/MonitorLogUtil";
import MonitorMetricUtil from "../../../../Server/Utils/Monitor/MonitorMetricUtil";
import MonitorStatusTimelineUtil from "../../../../Server/Utils/Monitor/MonitorStatusTimeline";
import MonitorSummaryCapture from "../../../../Server/Utils/Monitor/MonitorSummaryCapture";
import MonitorMaintenanceSuppression from "../../../../Server/Utils/Monitor/MonitorMaintenanceSuppression";
import MonitorDependencySuppression from "../../../../Server/Utils/Monitor/MonitorDependencySuppression";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import MonitorProbeService from "../../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../../Server/Services/MonitorStatusService";
import MonitorStatusTimelineService from "../../../../Server/Services/MonitorStatusTimelineService";
import ProjectService from "../../../../Server/Services/ProjectService";
import Semaphore from "../../../../Server/Infrastructure/Semaphore";
import ProjectScopedReferenceValidator from "../../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import logger from "../../../../Server/Utils/Logger";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatusTimeline from "../../../../Models/DatabaseModels/MonitorStatusTimeline";
import AggregatedResult from "../../../../Types/BaseDatabase/AggregatedResult";
import MetricsViewConfig from "../../../../Types/Metrics/MetricsViewConfig";
import { NoDataPolicy } from "../../../../Types/Monitor/CriteriaFilter";
import MetricMonitorResponse from "../../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import { MonitorEvaluationEvent } from "../../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import { getRumAlertTemplateById } from "../../../../Types/Monitor/RumAlertTemplates";
import ObjectID from "../../../../Types/ObjectID";
import ProbeApiIngestResponse from "../../../../Types/Probe/ProbeApiIngestResponse";
import RollingTime from "../../../../Types/RollingTime/RollingTime";
import RollingTimeUtil from "../../../../Types/RollingTime/RollingTimeUtil";
import SessionReplayBudgetMetricType from "../../../../Types/Rum/SessionReplayBudgetMetricType";
import SessionReplayBudgetMetricTypeUtil from "../../../../Utils/SessionReplay/SessionReplayBudgetMetricType";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A SESSION REPLAY BUDGET MONITOR AFTER THE RESET (#13804), on the path
 * every telemetry check takes: the worker's answer goes into
 * MonitorResourceUtil.monitorResource, through the real criteria evaluator
 * and the real pass that resolves open alerts.
 *
 * The day's budget was spent: the breach criteria took the monitor Offline
 * and opened its alert. At 00:00 UTC the counter starts again, and the
 * sweep posts nothing while nothing is uploaded, so once the last reading
 * has left the 15-minute window the check reads an empty window. The
 * template counts it as 0% on its Healthy criteria (Treat As Zero): the
 * monitor comes back Online and the alert resolves.
 *
 * Left at Ignore, the empty window would meet no criteria. The alert would
 * resolve all the same, but a monitor a problem criteria moved off its
 * default status keeps that status until a criteria that brings it back is
 * met (#10743): Offline, with nothing open, for as long as nothing is
 * uploaded.
 *
 * Postgres, Redis and the incident machinery are stood in for; what is
 * asserted is what they are asked to do.
 */

const NOW: Date = new Date(Date.UTC(2026, 11, 12, 0, 20, 30));

const ONLINE: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const OFFLINE: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OPEN_ALERT_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);

const TEMPLATE_IDS: Array<string> = [
  "rum-session-replay-daily-budget-nearly-spent",
  "rum-session-replay-daily-budget-spent",
  "rum-session-replay-monthly-budget-nearly-spent",
  "rum-session-replay-monthly-budget-spent",
];

let monitor: Monitor;
let step: MonitorStep;
let timelineCreate: jest.SpyInstance;
let updateTimeline: jest.SpyInstance;
let isAlertOpen: boolean;
let resolvedAlerts: Array<string>;

function budgetStep(templateId: string): MonitorStep {
  return getRumAlertTemplateById(templateId)!.getMonitorStep({
    rumApplicationId: ObjectID.generate().toString(),
    onlineMonitorStatusId: ONLINE,
    offlineMonitorStatusId: OFFLINE,
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: "Storefront",
  });
}

function useStep(monitorStep: MonitorStep): void {
  step = monitorStep;
  const monitorSteps: MonitorSteps = new MonitorSteps();
  monitorSteps.data = {
    monitorStepsInstanceArray: [step],
    defaultMonitorStatusId: ONLINE,
  };
  monitor.monitorSteps = monitorSteps;
}

// The criteria that sets this status: the breach's Offline, Healthy's Online.
function criteriaSetting(status: ObjectID): MonitorCriteriaInstance {
  return step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray.find(
    (criteria: MonitorCriteriaInstance): boolean => {
      return criteria.data!.monitorStatusId!.toString() === status.toString();
    },
  )!;
}

// The alert the spent budget opened, as the resolve pass reads it.
function openAlert(): Alert {
  const alert: Alert = new Alert();
  alert.id = OPEN_ALERT_ID;
  alert.projectId = monitor.projectId!;
  alert.title = "[RUM] Session replay daily budget spent - Storefront";
  alert.createdCriteriaId = criteriaSetting(OFFLINE).data!.id.toString();
  return alert;
}

// The check after the reset: the window holds no reading at all.
function emptyWindow(): MetricMonitorResponse {
  const view: MetricsViewConfig = MonitorStep.getMetricsViewConfig(step)!;
  const metricName: SessionReplayBudgetMetricType = view.queryConfigs[0]!
    .metricQueryData.filterData.metricName as SessionReplayBudgetMetricType;

  return {
    projectId: monitor.projectId!,
    monitorId: monitor.id!,
    metricViewConfig: view,
    metricResult: [...view.queryConfigs, ...view.formulaConfigs].map(
      (): AggregatedResult => {
        return { data: [] };
      },
    ),
    nativeUnitsByMetricName: {
      [metricName.toLowerCase()]:
        SessionReplayBudgetMetricTypeUtil.getUnit(metricName),
    },
    startAndEndDate: RollingTimeUtil.convertToStartAndEndDate(
      RollingTime.Past15Minutes,
      NOW,
    ),
  };
}

function eventOf(
  response: ProbeApiIngestResponse,
  type: string,
): MonitorEvaluationEvent | undefined {
  return (response.evaluationSummary?.events || []).find(
    (event: MonitorEvaluationEvent): boolean => {
      return event.type === type;
    },
  );
}

describe("MonitorResourceUtil: a session replay budget monitor after the reset", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);

    monitor = new Monitor();
    monitor.id = new ObjectID("33333333-3333-4333-8333-333333333333");
    monitor.projectId = new ObjectID("44444444-4444-4444-8444-444444444444");
    monitor.name = "Storefront - Session Replay Daily Budget Spent";
    monitor.monitorType = MonitorType.Metrics;
    // The spent budget took the monitor Offline, and its alert is open.
    monitor.currentMonitorStatusId = OFFLINE;
    useStep(budgetStep("rum-session-replay-daily-budget-spent"));

    isAlertOpen = true;
    resolvedAlerts = [];

    jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
    jest.spyOn(Semaphore, "lock").mockResolvedValue({} as never);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);
    jest
      .spyOn(MonitorService, "findOneById")
      .mockResolvedValue(monitor as never);
    jest
      .spyOn(MonitorService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest.spyOn(MonitorProbeService, "findBy").mockResolvedValue([] as never);
    jest
      .spyOn(MonitorStatusService, "findOneBy")
      .mockResolvedValue(null as never);
    jest
      .spyOn(MonitorStatusTimelineService, "findOneBy")
      .mockImplementation(() => {
        const timeline: MonitorStatusTimeline = new MonitorStatusTimeline();
        timeline.monitorStatusId = monitor.currentMonitorStatusId!;
        return Promise.resolve(timeline) as never;
      });
    jest
      .spyOn(ProjectScopedReferenceValidator, "isUsableInProject")
      .mockResolvedValue(true);
    timelineCreate = jest
      .spyOn(MonitorStatusTimelineService, "create")
      .mockResolvedValue(new MonitorStatusTimeline() as never);
    jest
      .spyOn(MonitorMetricUtil, "saveMonitorMetrics")
      .mockResolvedValue(undefined);
    jest.spyOn(MonitorLogUtil, "saveMonitorLog").mockReturnValue(undefined);
    updateTimeline = jest
      .spyOn(MonitorStatusTimelineUtil, "updateMonitorStatusTimeline")
      .mockResolvedValue(null as never);
    jest
      .spyOn(MonitorMaintenanceSuppression, "getMaintenanceSuppression")
      .mockResolvedValue({
        suppressedSeriesFingerprints: new Set<string>(),
        suppressingDatabaseServerIds: [],
      } as never);
    jest
      .spyOn(MonitorDependencySuppression, "getDependencySuppression")
      .mockResolvedValue({ isSuppressed: false } as never);
    jest
      .spyOn(MonitorSummaryCapture, "capture")
      .mockResolvedValue(null as never);
    jest
      .spyOn(MonitorIncident, "checkOpenIncidentsAndCloseIfResolved")
      .mockResolvedValue([] as never);
    jest
      .spyOn(
        MonitorIncident,
        "criteriaMetCreateIncidentsAndUpdateMonitorStatus",
      )
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(MonitorAlert, "criteriaMetCreateAlertsAndUpdateMonitorStatus")
      .mockResolvedValue(undefined as never);

    // The alerts: the real resolve pass, over the one the spent budget opened.
    jest
      .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
      .mockResolvedValue([ObjectID.generate()]);
    jest.spyOn(AlertService, "findBy").mockImplementation(() => {
      return Promise.resolve(isAlertOpen ? [openAlert()] : []) as never;
    });
    jest
      .spyOn(
        MonitorAlert as unknown as {
          resolveOpenAlert: (input: { openAlert: Alert }) => Promise<void>;
        },
        "resolveOpenAlert",
      )
      .mockImplementation(async (input: { openAlert: Alert }) => {
        isAlertOpen = false;
        resolvedAlerts.push(input.openAlert.id!.toString());
      });

    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([]);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([] as never);

    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test.each(TEMPLATE_IDS)(
    "%s: the empty window counts as 0% on Healthy, so the monitor comes back Online and the alert resolves",
    async (templateId: string) => {
      useStep(budgetStep(templateId));

      const response: ProbeApiIngestResponse =
        await MonitorResourceUtil.monitorResource(emptyWindow());

      const healthy: MonitorCriteriaInstance = criteriaSetting(ONLINE);

      expect(response.criteriaMetId).toBe(healthy.data!.id.toString());

      // Back Online: the status Healthy sets, which is the monitor's default.
      expect(updateTimeline).toHaveBeenCalledTimes(1);
      expect(
        (
          updateTimeline.mock.calls[0]![0] as {
            criteriaInstance: MonitorCriteriaInstance;
          }
        ).criteriaInstance.data!.monitorStatusId!.toString(),
      ).toBe(ONLINE.toString());

      expect(resolvedAlerts).toEqual([OPEN_ALERT_ID.toString()]);
      expect(eventOf(response, "monitor-status-kept")).toBeUndefined();
    },
  );

  /*
   * What the criteria test used to pin: Ignore on both criteria, so an empty
   * window meets neither. The alert resolves, but the monitor keeps the
   * Offline status the spent budget gave it.
   */
  test("left at Ignore, the empty window meets no criteria: the alert resolves, but the monitor stays Offline", async () => {
    for (const criteria of step.data!.monitorCriteria.data!
      .monitorCriteriaInstanceArray) {
      for (const filter of criteria.data!.filters) {
        filter.metricMonitorOptions!.onNoDataPolicy = NoDataPolicy.Ignore;
      }
    }

    const response: ProbeApiIngestResponse =
      await MonitorResourceUtil.monitorResource(emptyWindow());

    expect(response.criteriaMetId).toBeUndefined();
    expect(response.statusKeptForRecoveryCriteriaIds).toEqual([
      criteriaSetting(ONLINE).data!.id.toString(),
    ]);

    // Neither a change to Healthy's status nor a move to the default one.
    expect(updateTimeline).not.toHaveBeenCalled();
    expect(timelineCreate).not.toHaveBeenCalled();

    expect(resolvedAlerts).toEqual([OPEN_ALERT_ID.toString()]);
    expect(eventOf(response, "monitor-status-kept")?.message).toBe(
      'The monitor keeps its status: no criteria matched, and it comes back only when "Healthy" is met.',
    );
  });
});
