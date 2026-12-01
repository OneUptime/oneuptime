/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import { render, screen, within } from "@testing-library/react";
import React, { act } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import StatusPageGroupStatusAggregation from "../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import StatusPageGroupViewMode from "../../../Types/StatusPage/StatusPageGroupViewMode";
import Navigation from "../../../UI/Utils/Navigation";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";

const NOW: Date = new Date("2026-11-12T10:00:00.000Z");
const STATUS_PAGE_ID: string = "43000000-0000-4000-8000-000000000001";

const OPERATIONAL_STATUS_ID: string = "13000000-0000-4000-8000-000000000001";
const DEGRADED_STATUS_ID: string = "13000000-0000-4000-8000-000000000002";
const OFFLINE_STATUS_ID: string = "13000000-0000-4000-8000-000000000003";

const PARTIAL_GROUP_ID: string = "63000000-0000-4000-8000-000000000001";
const THRESHOLD_GROUP_ID: string = "63000000-0000-4000-8000-000000000002";
const BEST_GROUP_ID: string = "63000000-0000-4000-8000-000000000003";
const GRID_GROUP_ID: string = "63000000-0000-4000-8000-000000000004";

interface StatusDef {
  name: string;
  color: string;
  priority: number;
  isOperationalState: boolean;
  isOfflineState: boolean;
}

const STATUSES: Record<string, StatusDef> = {
  [OPERATIONAL_STATUS_ID]: {
    name: "Operational",
    color: "#2ab57d",
    priority: 1,
    isOperationalState: true,
    isOfflineState: false,
  },
  [DEGRADED_STATUS_ID]: {
    name: "Degraded",
    color: "#ffbf53",
    priority: 2,
    isOperationalState: false,
    isOfflineState: false,
  },
  [OFFLINE_STATUS_ID]: {
    name: "Offline",
    color: "#fd625e",
    priority: 3,
    isOperationalState: false,
    isOfflineState: true,
  },
};

let mockRespondToPost: () => HTTPResponse<JSONObject> =
  (): HTTPResponse<JSONObject> => {
    throw new Error("mockRespondToPost was not set");
  };

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isLoggedIn: () => {
        return true;
      },
      logout: () => {
        return Promise.resolve();
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/StatusPage/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      post: () => {
        return Promise.resolve(mockRespondToPost());
      },
      getDefaultHeaders: () => {
        return {};
      },
      getFriendlyMessage: (error: { message?: string }) => {
        return error?.message || "Something went wrong";
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/StatusPage/src/Components/Page/Page",
  () => {
    return {
      __esModule: true,
      default: (props: { children: React.ReactNode }) => {
        return <div>{props.children}</div>;
      },
    };
  },
);

jest.mock("react-i18next", () => {
  const enLocale: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const lookUp: (key: string, isFlat: boolean) => string | undefined = (
    key: string,
    isFlat: boolean,
  ): string | undefined => {
    const parts: Array<string> = isFlat ? [key] : key.split(".");
    let node: unknown = enLocale;
    for (const part of parts) {
      if (!node || typeof node !== "object") {
        return undefined;
      }
      node = (node as Record<string, unknown>)[part];
    }
    return typeof node === "string" ? node : undefined;
  };

  return {
    initReactI18next: { type: "3rdParty", init: () => {} },
    useTranslation: () => {
      return {
        t: (
          key: string,
          opts?: { defaultValue?: string } & Record<string, unknown>,
        ): string => {
          let out: string =
            lookUp(key, opts?.["keySeparator"] === false) ??
            opts?.defaultValue ??
            key;
          for (const name of Object.keys(opts || {})) {
            const raw: unknown = (opts as Record<string, unknown>)[name];
            if (
              name === "defaultValue" ||
              (typeof raw !== "string" && typeof raw !== "number")
            ) {
              continue;
            }
            out = out.split(`{{${name}}}`).join(String(raw));
          }
          return out;
        },
        i18n: { resolvedLanguage: "en", language: "en" },
      };
    },
  };
});

function objectId(value: string): { _type: string; value: string } {
  return { _type: "ObjectID", value: value };
}

function color(value: string): { _type: string; value: string } {
  return { _type: "Color", value: value };
}

function statusJson(statusId: string): JSONObject {
  const def: StatusDef = STATUSES[statusId]!;
  return {
    _id: statusId,
    name: def.name,
    color: color(def.color),
    priority: def.priority,
    isOperationalState: def.isOperationalState,
    isOfflineState: def.isOfflineState,
  };
}

let seq: number = 0;

function resourceJson(data: {
  name: string;
  statusId: string;
  groupId: string;
  row?: string | undefined;
  column?: string | undefined;
}): JSONObject {
  seq += 1;
  const suffix: string = String(seq).padStart(12, "0");
  return {
    _id: `33000000-0000-4000-8000-${suffix}`,
    displayName: data.name,
    showCurrentStatus: true,
    showUptimePercent: false,
    showStatusHistoryChart: false,
    order: seq,
    monitorId: objectId(`23000000-0000-4000-8000-${suffix}`),
    monitor: {
      _id: `23000000-0000-4000-8000-${suffix}`,
      currentMonitorStatusId: objectId(data.statusId),
    },
    statusPageGroupId: objectId(data.groupId),
    ...(data.row ? { rowAxisValue: data.row } : {}),
    ...(data.column ? { columnAxisValue: data.column } : {}),
  };
}

function groupJson(data: {
  id: string;
  name: string;
  order: number;
  statusAggregation: StatusPageGroupStatusAggregation;
  offlineThresholdPercent?: number | undefined;
  viewMode?: StatusPageGroupViewMode | undefined;
  rows?: Array<string> | undefined;
  columns?: Array<string> | undefined;
}): JSONObject {
  return {
    _id: data.id,
    name: data.name,
    order: data.order,
    isExpandedByDefault: false,
    showCurrentStatus: true,
    showUptimePercent: false,
    statusAggregation: data.statusAggregation,
    ...(data.offlineThresholdPercent !== undefined
      ? { offlineThresholdPercent: data.offlineThresholdPercent }
      : {}),
    viewMode: data.viewMode || StatusPageGroupViewMode.List,
    ...(data.rows ? { rowAxisValues: data.rows.join(", ") } : {}),
    ...(data.columns ? { columnAxisValues: data.columns.join(", ") } : {}),
  };
}

function serveOverview(data: {
  groups: Array<JSONObject>;
  resources: Array<JSONObject>;
  overallStatusId: string;
}): void {
  const payload: JSONObject = {
    statusPage: {
      _id: STATUS_PAGE_ID,
      defaultBarColor: color("#5F5F5F"),
      downtimeMonitorStatuses: [{ _id: OFFLINE_STATUS_ID }],
      showOverallUptimePercentOnStatusPage: false,
      showUptimeHistoryInDays: 30,
    },
    resourceGroups: data.groups,
    statusPageResources: data.resources,
    monitorStatuses: [
      statusJson(OPERATIONAL_STATUS_ID),
      statusJson(DEGRADED_STATUS_ID),
      statusJson(OFFLINE_STATUS_ID),
    ],
    monitorStatusTimelines: [],
    uptimeDailyAggregate: {
      monitors: [],
      isComplete: true,
      completeFrom: null,
      timezone: "UTC",
    },
    statusPageHistoryChartBarColorRules: [],
    incidentStateTimelines: [],
    scheduledMaintenanceStateTimelines: [],
    scheduledMaintenanceEvents: [],
    scheduledMaintenanceEventsPublicNotes: [],
    activeAnnouncements: [],
    activeIncidents: [],
    activeEpisodes: [],
    incidentPublicNotes: [],
    episodePublicNotes: [],
    episodeStateTimelines: [],
    timelineIncidents: [],
    monitorsInGroup: {},
    monitorGroupCurrentStatuses: {},
    overallStatus: statusJson(data.overallStatusId),
  };

  mockRespondToPost = (): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(200, payload, {});
  };
}

async function renderOverview(): Promise<void> {
  await act(async () => {
    render(<Overview pageRoute={new Route("/")} onLoadComplete={() => {}} />);
  });
}

function rollupOf(groupName: string): HTMLElement {
  const header: HTMLElement | undefined = screen
    .getAllByTestId("status-page-group-header")
    .find((candidate: HTMLElement): boolean => {
      return within(candidate).queryByText(groupName) !== null;
    });

  if (!header) {
    throw new Error(`No status page group is named ${groupName}.`);
  }

  return within(header).getByTestId("status-page-group-rollup");
}

describe("Public Status Page Overview group status aggregation", () => {
  beforeEach(() => {
    seq = 0;
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    jest
      .spyOn(StatusPageUtil, "getStatusPageId")
      .mockReturnValue(new ObjectID(STATUS_PAGE_ID));
    jest.spyOn(StatusPageUtil, "isPreviewPage").mockReturnValue(false);
    jest.spyOn(StatusPageUtil, "isPrivateStatusPage").mockReturnValue(false);
    jest.spyOn(Navigation, "getQueryStringByName").mockReturnValue(null);
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("renders aggregated statuses on collapsed list group headers for Partial Outage, Threshold, and Best Status", async () => {
    serveOverview({
      groups: [
        groupJson({
          id: PARTIAL_GROUP_ID,
          name: "API Nodes",
          order: 1,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }),
        groupJson({
          id: THRESHOLD_GROUP_ID,
          name: "Workers",
          order: 2,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 50,
        }),
        groupJson({
          id: BEST_GROUP_ID,
          name: "Redundant DNS",
          order: 3,
          statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
        }),
      ],
      resources: [
        // API Nodes (Partial Outage): 1 Offline + 1 Operational -> Degraded
        resourceJson({
          name: "API-1",
          statusId: OFFLINE_STATUS_ID,
          groupId: PARTIAL_GROUP_ID,
        }),
        resourceJson({
          name: "API-2",
          statusId: OPERATIONAL_STATUS_ID,
          groupId: PARTIAL_GROUP_ID,
        }),
        // Workers (Threshold 50%): 1 Offline + 1 Operational = 50% -> Offline
        resourceJson({
          name: "Worker-1",
          statusId: OFFLINE_STATUS_ID,
          groupId: THRESHOLD_GROUP_ID,
        }),
        resourceJson({
          name: "Worker-2",
          statusId: OPERATIONAL_STATUS_ID,
          groupId: THRESHOLD_GROUP_ID,
        }),
        // Redundant DNS (Best Status): 1 Offline + 1 Operational -> Operational
        resourceJson({
          name: "DNS-Primary",
          statusId: OFFLINE_STATUS_ID,
          groupId: BEST_GROUP_ID,
        }),
        resourceJson({
          name: "DNS-Secondary",
          statusId: OPERATIONAL_STATUS_ID,
          groupId: BEST_GROUP_ID,
        }),
      ],
      overallStatusId: OFFLINE_STATUS_ID,
    });

    await renderOverview();

    expect(rollupOf("API Nodes")).toHaveTextContent("Degraded");
    expect(rollupOf("Workers")).toHaveTextContent("Offline");
    expect(rollupOf("Redundant DNS")).toHaveTextContent("Operational");
  });

  test("rolls up nested groups bottom-up on the public overview page", async () => {
    const parentGroup: JSONObject = groupJson({
      id: PARTIAL_GROUP_ID,
      name: "Global Platform",
      order: 1,
      statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
    });
    parentGroup["isExpandedByDefault"] = true;

    const childBest: JSONObject = groupJson({
      id: BEST_GROUP_ID,
      name: "Redundant Edge",
      order: 2,
      statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
    });
    childBest["parentStatusPageGroupId"] = objectId(PARTIAL_GROUP_ID);

    const childWorst: JSONObject = groupJson({
      id: THRESHOLD_GROUP_ID,
      name: "Primary Billing",
      order: 3,
      statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
    });
    childWorst["parentStatusPageGroupId"] = objectId(PARTIAL_GROUP_ID);

    serveOverview({
      groups: [parentGroup, childBest, childWorst],
      resources: [
        // Redundant Edge (BestStatus): 1 Offline + 1 Operational -> Operational
        resourceJson({
          name: "Edge-1",
          statusId: OFFLINE_STATUS_ID,
          groupId: BEST_GROUP_ID,
        }),
        resourceJson({
          name: "Edge-2",
          statusId: OPERATIONAL_STATUS_ID,
          groupId: BEST_GROUP_ID,
        }),
        // Primary Billing (WorstStatus): 1 Offline -> Offline
        resourceJson({
          name: "Billing-1",
          statusId: OFFLINE_STATUS_ID,
          groupId: THRESHOLD_GROUP_ID,
        }),
      ],
      overallStatusId: DEGRADED_STATUS_ID,
    });

    await renderOverview();

    expect(rollupOf("Redundant Edge")).toHaveTextContent("Operational");
    expect(rollupOf("Primary Billing")).toHaveTextContent("Offline");
    expect(rollupOf("Global Platform")).toHaveTextContent("Degraded");
  });

  test("aggregates multi-monitor cells inside a Grid group using the group's aggregation mode", async () => {
    const gridGroup: JSONObject = groupJson({
      id: GRID_GROUP_ID,
      name: "Edge Matrix",
      order: 1,
      statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      viewMode: StatusPageGroupViewMode.Grid,
      rows: ["Gateway"],
      columns: ["US"],
    });
    gridGroup["isExpandedByDefault"] = true;

    serveOverview({
      groups: [gridGroup],
      resources: [
        // Two monitors placed in the exact same (Gateway, US) cell: 1 Offline + 1 Operational -> Degraded under Partial Outage!
        resourceJson({
          name: "US-Gateway-A",
          statusId: OFFLINE_STATUS_ID,
          groupId: GRID_GROUP_ID,
          row: "Gateway",
          column: "US",
        }),
        resourceJson({
          name: "US-Gateway-B",
          statusId: OPERATIONAL_STATUS_ID,
          groupId: GRID_GROUP_ID,
          row: "Gateway",
          column: "US",
        }),
      ],
      overallStatusId: DEGRADED_STATUS_ID,
    });

    await renderOverview();

    const gridTable: HTMLElement = screen.getByRole("table");
    expect(within(gridTable).getByText("Degraded")).toBeInTheDocument();
    expect(within(gridTable).queryByText("Offline")).not.toBeInTheDocument();
  });
});
