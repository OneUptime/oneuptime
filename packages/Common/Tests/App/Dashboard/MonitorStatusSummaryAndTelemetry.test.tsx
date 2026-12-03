import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React from "react";
import { Mock } from "jest-mock";
import MonitorStatusSummaryCards, {
  hasAnyMonitor,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorStatusSummaryCards";
import {
  applyMonitorStatusSummaryTile,
  getMonitorStatusSummaryTileQuery,
  isMonitorStatusSummaryTileApplied,
  MONITOR_MONITORING_FACET_KEY,
  MONITOR_STATUS_FACET_KEY,
  MONITOR_STATUS_SUMMARY_TILES,
  MonitorMonitoringFacetValue,
  MonitorStatusBuckets,
  MonitorStatusSummaryTile,
  MonitorStatusSummaryTileKey,
  partitionMonitorStatusIds,
  shouldShowMonitorStatusSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorStatusSummaryTiles";
import {
  extractMonitorRowTelemetry,
  MonitorRowTelemetry,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorListTelemetry";
import {
  FacetOperatorMap,
  FacetSelectionMap,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FacetTileSelection";
import { FilterOperator } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe, {
  MonitorStepProbeResponse,
} from "../../../Models/DatabaseModels/MonitorProbe";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import { Gray500, Red500 } from "../../../Types/BrandColors";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import MonitorListTelemetryUtil from "../../../Utils/Monitor/MonitorListTelemetryUtil";

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-5555-4aaa-8bbb-000000000101",
);
const OP_STATUS_ID: string = "11111111-1111-4111-8111-000000000001";
const DEG_STATUS_ID: string = "11111111-1111-4111-8111-000000000002";
const OFF_STATUS_ID: string = "11111111-1111-4111-8111-000000000003";

function makeStatus(
  id: string,
  flags: { isOperationalState?: boolean; isOfflineState?: boolean },
): MonitorStatus {
  return Object.assign(new MonitorStatus(), {
    _id: id,
    isOperationalState: Boolean(flags.isOperationalState),
    isOfflineState: Boolean(flags.isOfflineState),
  });
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
});

describe("MonitorStatusSummaryTiles pure rules (#11993)", () => {
  test("Paused uses calm grey tone, never red/danger (DeliberateStatesNotDangerGuard)", () => {
    const pausedTile: MonitorStatusSummaryTile | undefined =
      MONITOR_STATUS_SUMMARY_TILES.find(
        (tile: MonitorStatusSummaryTile): boolean => {
          return tile.key === MonitorStatusSummaryTileKey.Paused;
        },
      );

    expect(pausedTile).toBeDefined();
    expect(pausedTile!.dotColor).toEqual(Gray500);
    expect(pausedTile!.dotColor).not.toEqual(Red500);
    expect(pausedTile!.attentionClassName).toBe("text-gray-900");
    expect(pausedTile!.attentionClassName).not.toContain("red");
  });

  test("partitions statuses into operational, degraded, and offline buckets (offline takes precedence)", () => {
    const buckets: MonitorStatusBuckets = partitionMonitorStatusIds([
      makeStatus(OP_STATUS_ID, { isOperationalState: true }),
      makeStatus(DEG_STATUS_ID, {}),
      makeStatus(OFF_STATUS_ID, { isOfflineState: true }),
      makeStatus("11111111-1111-4111-8111-000000000004", {
        isOperationalState: true,
        isOfflineState: true,
      }),
    ]);

    expect(buckets.operational).toEqual([OP_STATUS_ID]);
    expect(buckets.degraded).toEqual([DEG_STATUS_ID]);
    expect(buckets.offline).toEqual([
      OFF_STATUS_ID,
      "11111111-1111-4111-8111-000000000004",
    ]);
  });

  test("shows summary on unscoped live monitor list, and hides on archived or pre-filtered status/disabled views", () => {
    expect(
      shouldShowMonitorStatusSummary({
        query: { projectId: PROJECT_ID },
        isArchivedView: false,
      }),
    ).toBe(true);

    expect(
      shouldShowMonitorStatusSummary({
        query: { projectId: PROJECT_ID },
        isArchivedView: true,
      }),
    ).toBe(false);

    expect(
      shouldShowMonitorStatusSummary({
        query: { projectId: PROJECT_ID },
        isArchivedView: false,
        showStatusSummary: false,
      }),
    ).toBe(false);

    expect(
      shouldShowMonitorStatusSummary({
        query: { disableActiveMonitoring: true },
        isArchivedView: false,
      }),
    ).toBe(false);

    expect(
      shouldShowMonitorStatusSummary({
        query: { currentMonitorStatus: { isOperationalState: false } },
        isArchivedView: false,
      }),
    ).toBe(false);
  });

  test("builds accurate tile count queries for Operational, Degraded, Offline, and Paused", () => {
    const byKey: Record<MonitorStatusSummaryTileKey, MonitorStatusSummaryTile> =
      Object.fromEntries(
        MONITOR_STATUS_SUMMARY_TILES.map(
          (
            tile: MonitorStatusSummaryTile,
          ): [MonitorStatusSummaryTileKey, MonitorStatusSummaryTile] => {
            return [tile.key, tile];
          },
        ),
      ) as Record<MonitorStatusSummaryTileKey, MonitorStatusSummaryTile>;

    expect(
      getMonitorStatusSummaryTileQuery({
        tile: byKey[MonitorStatusSummaryTileKey.Operational],
        baseQuery: { isArchived: false },
        projectId: PROJECT_ID,
      }),
    ).toEqual({
      isArchived: false,
      projectId: PROJECT_ID,
      disableActiveMonitoring: false,
      currentMonitorStatus: {
        projectId: PROJECT_ID,
        isOperationalState: true,
        isOfflineState: false,
      },
    });

    expect(
      getMonitorStatusSummaryTileQuery({
        tile: byKey[MonitorStatusSummaryTileKey.Degraded],
        baseQuery: { isArchived: false },
        projectId: PROJECT_ID,
      }),
    ).toEqual({
      isArchived: false,
      projectId: PROJECT_ID,
      disableActiveMonitoring: false,
      currentMonitorStatus: {
        projectId: PROJECT_ID,
        isOperationalState: false,
        isOfflineState: false,
      },
    });

    expect(
      getMonitorStatusSummaryTileQuery({
        tile: byKey[MonitorStatusSummaryTileKey.Offline],
        baseQuery: { isArchived: false },
        projectId: PROJECT_ID,
      }),
    ).toEqual({
      isArchived: false,
      projectId: PROJECT_ID,
      disableActiveMonitoring: false,
      currentMonitorStatus: {
        projectId: PROJECT_ID,
        isOfflineState: true,
      },
    });

    expect(
      getMonitorStatusSummaryTileQuery({
        tile: byKey[MonitorStatusSummaryTileKey.Paused],
        baseQuery: { isArchived: false },
        projectId: PROJECT_ID,
      }),
    ).toEqual({
      isArchived: false,
      projectId: PROJECT_ID,
      disableActiveMonitoring: true,
    });
  });

  test("clicking a tile applies its facet selections, and clicking again toggles them off", () => {
    const buckets: MonitorStatusBuckets = {
      operational: [OP_STATUS_ID],
      degraded: [DEG_STATUS_ID],
      offline: [OFF_STATUS_ID],
    };

    let selections: FacetSelectionMap = {};
    let operators: FacetOperatorMap = {};

    const setFacetSelection: (
      key: string,
      values: Array<string>,
      operator?: FilterOperator,
    ) => void = (
      key: string,
      values: Array<string>,
      operator?: FilterOperator,
    ): void => {
      selections = { ...selections, [key]: values };

      if (operator) {
        operators = { ...operators, [key]: operator };
      }
    };

    const offlineTile: MonitorStatusSummaryTile =
      MONITOR_STATUS_SUMMARY_TILES.find(
        (tile: MonitorStatusSummaryTile): boolean => {
          return tile.key === MonitorStatusSummaryTileKey.Offline;
        },
      )!;

    // First click applies Offline + Active monitoring.
    applyMonitorStatusSummaryTile({
      tile: offlineTile,
      statusBuckets: buckets,
      facetSelections: selections,
      facetOperators: operators,
      setFacetSelection: setFacetSelection,
    });

    expect(selections[MONITOR_STATUS_FACET_KEY]).toEqual([OFF_STATUS_ID]);
    expect(selections[MONITOR_MONITORING_FACET_KEY]).toEqual([
      MonitorMonitoringFacetValue.Active,
    ]);
    expect(
      isMonitorStatusSummaryTileApplied({
        tile: offlineTile,
        statusBuckets: buckets,
        facetSelections: selections,
        facetOperators: operators,
      }),
    ).toBe(true);

    // Second click clears the tile's facets.
    applyMonitorStatusSummaryTile({
      tile: offlineTile,
      statusBuckets: buckets,
      facetSelections: selections,
      facetOperators: operators,
      setFacetSelection: setFacetSelection,
    });

    expect(selections[MONITOR_STATUS_FACET_KEY]).toEqual([]);
    expect(selections[MONITOR_MONITORING_FACET_KEY]).toEqual([]);
    expect(
      isMonitorStatusSummaryTileApplied({
        tile: offlineTile,
        statusBuckets: buckets,
        facetSelections: selections,
        facetOperators: operators,
      }),
    ).toBe(false);
  });
});

describe("MonitorStatusSummaryCards component (#11993)", () => {
  beforeEach(() => {
    window.localStorage.clear();
    // The project's statuses are read through the cache (#12436).
    ModelListCache.invalidate();
  });

  afterEach(() => {
    ModelListCache.invalidate();
  });

  test("renders clickable Operational / Degraded / Offline / Paused tiles with counts and fires onTileClick", async () => {
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [
        makeStatus(OP_STATUS_ID, { isOperationalState: true }),
        makeStatus(DEG_STATUS_ID, {}),
        makeStatus(OFF_STATUS_ID, { isOfflineState: true }),
      ],
      count: 3,
      skip: 0,
      limit: 100,
    } as never);

    // The four tiles' monitors, in one grouped count (#12436).
    jest.spyOn(ModelAPI, "countByGroup").mockResolvedValue({
      groups: [
        {
          values: {
            currentMonitorStatusId: OP_STATUS_ID,
            disableActiveMonitoring: false,
          },
          count: 14,
        },
        {
          values: {
            currentMonitorStatusId: OP_STATUS_ID,
            disableActiveMonitoring: true,
          },
          count: 3,
        },
        {
          values: {
            currentMonitorStatusId: DEG_STATUS_ID,
            disableActiveMonitoring: false,
          },
          count: 2,
        },
        {
          values: {
            currentMonitorStatusId: OFF_STATUS_ID,
            disableActiveMonitoring: false,
          },
          count: 1,
        },
      ],
      hasMore: false,
    });

    const onTileClick: Mock<
      (tile: MonitorStatusSummaryTile, buckets: MonitorStatusBuckets) => void
    > = jest.fn();

    render(
      <MonitorStatusSummaryCards
        projectId={PROJECT_ID}
        baseQuery={{ isArchived: false }}
        facetSelections={{
          [MONITOR_MONITORING_FACET_KEY]: [MonitorMonitoringFacetValue.Paused],
        }}
        facetOperators={{}}
        onTileClick={onTileClick}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("monitor-status-summary-cards"),
      ).toBeInTheDocument();
    });

    expect(
      screen.getByTestId("monitor-status-count-operational"),
    ).toHaveTextContent("14");
    expect(
      screen.getByTestId("monitor-status-count-degraded"),
    ).toHaveTextContent("2");
    expect(
      screen.getByTestId("monitor-status-count-offline"),
    ).toHaveTextContent("1");
    expect(screen.getByTestId("monitor-status-count-paused")).toHaveTextContent(
      "3",
    );

    // Paused tile reflects aria-pressed=true from facetSelections.
    const pausedButton: HTMLElement = screen
      .getByTestId("monitor-status-count-paused")
      .closest('[role="button"]')!;
    expect(pausedButton).toHaveAttribute("aria-pressed", "true");

    const offlineButton: HTMLElement = screen
      .getByTestId("monitor-status-count-offline")
      .closest('[role="button"]')!;
    fireEvent.click(offlineButton);

    expect(onTileClick).toHaveBeenCalledTimes(1);
    expect(onTileClick.mock.calls[0]![0].key).toBe(
      MonitorStatusSummaryTileKey.Offline,
    );
    expect(onTileClick.mock.calls[0]![1].offline).toEqual([OFF_STATUS_ID]);
  });

  test("hides completely when total monitor count is zero", async () => {
    expect(hasAnyMonitor({ operational: 0, paused: 0 })).toBe(false);
    expect(hasAnyMonitor({ operational: 1, paused: 0 })).toBe(true);

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 100,
    } as never);
    jest
      .spyOn(ModelAPI, "countByGroup")
      .mockResolvedValue({ groups: [], hasMore: false });

    render(
      <MonitorStatusSummaryCards
        projectId={PROJECT_ID}
        baseQuery={{ isArchived: false }}
        facetSelections={{}}
        facetOperators={{}}
      />,
    );

    await waitFor(() => {
      expect(ModelAPI.countByGroup).toHaveBeenCalledTimes(1);
    });

    expect(
      screen.queryByTestId("monitor-status-summary-cards"),
    ).not.toBeInTheDocument();
  });
});

describe("MonitorListTelemetry extraction (#11993, #12427)", () => {
  test("works a probe-based monitor's values out from its enabled MonitorProbe rows (on the server since #12427)", () => {
    const older: Date = new Date("2026-10-01T10:00:00.000Z");
    const newer: Date = new Date("2026-10-01T10:05:00.000Z");

    const probeA: MonitorProbe = Object.assign(new MonitorProbe(), {
      isEnabled: true,
      lastPingAt: older,
      lastMonitoringLog: {
        step1: {
          monitoredAt: older,
          responseTimeInMs: 180,
        },
      } as unknown as MonitorStepProbeResponse,
    });

    const probeB: MonitorProbe = Object.assign(new MonitorProbe(), {
      isEnabled: true,
      lastPingAt: newer,
      lastMonitoringLog: {
        step1: {
          monitoredAt: newer,
          responseTimeInMs: 42,
        },
      } as unknown as MonitorStepProbeResponse,
    });

    const disabledProbe: MonitorProbe = Object.assign(new MonitorProbe(), {
      isEnabled: false,
      lastPingAt: new Date("2026-10-01T11:00:00.000Z"),
      lastMonitoringLog: {
        step1: {
          monitoredAt: new Date("2026-10-01T11:00:00.000Z"),
          responseTimeInMs: 999,
        },
      } as unknown as MonitorStepProbeResponse,
    });

    const telemetry: MonitorRowTelemetry =
      MonitorListTelemetryUtil.getProbeTelemetry([
        probeA,
        probeB,
        disabledProbe,
      ]);

    expect(telemetry.lastCheckedAt?.toISOString()).toBe(newer.toISOString());
    expect(telemetry.responseTimeInMs).toBe(42);
  });

  test("a probe-based monitor shows the values the server worked out for it, and dashes when it has none", () => {
    const checkedAt: Date = new Date("2026-10-01T10:05:00.000Z");

    for (const monitorType of [
      MonitorType.API,
      MonitorType.Website,
      MonitorType.Ping,
      MonitorType.SyntheticMonitor,
    ]) {
      const monitor: Monitor = Object.assign(new Monitor(), {
        _id: "33333333-3333-4333-8333-000000000001",
        monitorType: monitorType,
      });

      expect(
        extractMonitorRowTelemetry(monitor, {
          lastCheckedAt: checkedAt,
          responseTimeInMs: 42,
        }),
      ).toEqual({ lastCheckedAt: checkedAt, responseTimeInMs: 42 });

      expect(extractMonitorRowTelemetry(monitor)).toEqual({
        lastCheckedAt: null,
        responseTimeInMs: null,
      });
    }

    // Values handed in for a monitor that is not probe-based are not its own.
    expect(
      extractMonitorRowTelemetry(
        Object.assign(new Monitor(), { monitorType: MonitorType.Manual }),
        { lastCheckedAt: checkedAt, responseTimeInMs: 42 },
      ),
    ).toEqual({ lastCheckedAt: null, responseTimeInMs: null });
  });

  test("extracts check timestamps for Server, IncomingRequest, IncomingEmail, Telemetry, and returns empty for Manual", () => {
    const t1: Date = new Date("2026-10-01T12:00:00.000Z");

    expect(
      extractMonitorRowTelemetry(
        Object.assign(new Monitor(), {
          monitorType: MonitorType.Server,
          serverMonitorRequestReceivedAt: t1,
        }),
      ),
    ).toEqual({ lastCheckedAt: t1, responseTimeInMs: null });

    expect(
      extractMonitorRowTelemetry(
        Object.assign(new Monitor(), {
          monitorType: MonitorType.IncomingRequest,
          incomingRequestMonitorHeartbeatCheckedAt: t1,
        }),
      ),
    ).toEqual({ lastCheckedAt: t1, responseTimeInMs: null });

    expect(
      extractMonitorRowTelemetry(
        Object.assign(new Monitor(), {
          monitorType: MonitorType.IncomingEmail,
          incomingEmailMonitorLastEmailReceivedAt: t1,
        }),
      ),
    ).toEqual({ lastCheckedAt: t1, responseTimeInMs: null });

    expect(
      extractMonitorRowTelemetry(
        Object.assign(new Monitor(), {
          monitorType: MonitorType.Logs,
          telemetryMonitorLastMonitorAt: t1,
        }),
      ),
    ).toEqual({ lastCheckedAt: t1, responseTimeInMs: null });

    expect(
      extractMonitorRowTelemetry(
        Object.assign(new Monitor(), {
          monitorType: MonitorType.Manual,
        }),
      ),
    ).toEqual({ lastCheckedAt: null, responseTimeInMs: null });
  });
});
