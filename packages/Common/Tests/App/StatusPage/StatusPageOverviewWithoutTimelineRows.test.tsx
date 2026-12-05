/**
 * @timezone America/New_York
 */
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React, { act } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Route from "../../../Types/API/Route";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import ColorClass from "../../../Types/Color";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import { MergedDowntimeTotals } from "../../../Types/StatusPage/MergedDowntimeTotals";
import StatusPageGroupViewMode from "../../../Types/StatusPage/StatusPageGroupViewMode";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
import {
  UptimeDayBucket,
  UptimeStatusDuration,
} from "../../../Types/StatusPage/UptimeDailyAggregate";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import Navigation from "../../../UI/Utils/Navigation";
import MonitorGroupMergedDowntimeUtil from "../../../Utils/StatusPage/MonitorGroupMergedDowntimeUtil";
import MonitorGroupUptimeDailyAggregateUtil from "../../../Utils/StatusPage/MonitorGroupUptimeDailyAggregateUtil";
import StatusPageOverviewTimelines from "../../../Utils/StatusPage/StatusPageOverviewTimelines";
import UptimeDailyAggregateUtil from "../../../Utils/StatusPage/UptimeDailyAggregateUtil";
import DayUptimeGraphUtil, {
  UptimeGraphDay,
} from "../../../Utils/Uptime/DayUptimeGraphUtil";
import Event from "../../../Utils/Uptime/Event";
import MonitorEvent from "../../../Utils/Uptime/MonitorEvent";
import UptimeUtil from "../../../Utils/Uptime/UptimeUtil";
import WorstStatusTimeline from "../../../Utils/Uptime/WorstStatusTimeline";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";

/*
 * A status page drawn without its timeline rows (issue #12393).
 *
 * The page asks for its overview with ?monitorStatusTimelines=false, and the
 * server leaves out the rows - up to 10,000 of them, about half a kilobyte
 * of JSON each, on every refresh of every visitor's page. The page draws
 * nothing from them: every bar, every uptime figure and the day breakdown
 * come from the day buckets the server measures from every row, and each
 * resource's status from its current status.
 *
 * Here, the real Overview page in New York, over a month that has the
 * clocks going back in it: a flapping monitor, a monitor group of three
 * with an outage across the change and a degraded spell, a monitor that
 * shows only its uptime, a monitor group in a grid, the sections' and the
 * page's overall uptime. Drawn from the same overview with its rows and
 * without them, the page is the same: its text, every bar's name, colour
 * and data, and the breakdown of a day.
 *
 * And so the comparison is known to see the rows when the page does draw
 * from them: from an overview without day buckets - a server from before
 * them - the page without its rows is not the same.
 *
 * The server is stood in for by a reference written apart from it: the
 * rows as events, merged by worst status, cut into the zone's days (as
 * StatusPageOverviewGroupDays.Shanghai.test.tsx).
 */

const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;
const WINDOW_DAYS: number = 30;

const TIMEZONE: string = "America/New_York";

// Noon in New York on 20 November.
const NOW: Date = new Date("2026-11-20T17:00:00.000Z");
const WINDOW_START: Date = new Date(NOW.getTime() - WINDOW_DAYS * DAY_MS);
// Every monitor was recorded from before the window opened.
const RECORDED_FROM: Date = new Date(WINDOW_START.getTime() - 2 * DAY_MS);

/*
 * The server sends at most 10,000 rows across the page, newest first. This
 * page's monitors write fewer, so the cap is scaled down to cut through
 * them the way it cuts through a busy page's.
 */
const ROW_CAP: number = 200;

const STATUS_PAGE_ID: string = "12393000-0000-4000-8000-000000000001";

const OPERATIONAL_STATUS_ID: string = "10000000-0000-4000-8000-000000000001";
const DEGRADED_STATUS_ID: string = "10000000-0000-4000-8000-000000000002";
const OFFLINE_STATUS_ID: string = "10000000-0000-4000-8000-000000000003";

const DOWNTIME_STATUS_IDS: Array<string> = [
  DEGRADED_STATUS_ID,
  OFFLINE_STATUS_ID,
];

function monitorId(n: number): string {
  return `20000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
}

const API_MONITOR_ID: string = monitorId(1);
const CHECKOUT_MONITOR_IDS: Array<string> = [
  monitorId(2),
  monitorId(3),
  monitorId(4),
];
const WEB_MONITOR_ID: string = monitorId(5);
const EU_ROUTER_ID: string = monitorId(6);

const ALL_MONITOR_IDS: Array<string> = [
  API_MONITOR_ID,
  ...CHECKOUT_MONITOR_IDS,
  WEB_MONITOR_ID,
  EU_ROUTER_ID,
];

const CHECKOUT_GROUP_ID: string = "70000000-0000-4000-8000-000000000001";
const EU_EDGE_GROUP_ID: string = "70000000-0000-4000-8000-000000000002";

const MONITORS_IN_GROUP: Dictionary<Array<string>> = {
  [CHECKOUT_GROUP_ID]: CHECKOUT_MONITOR_IDS,
  [EU_EDGE_GROUP_ID]: [EU_ROUTER_ID],
};

const INFRASTRUCTURE_SECTION_ID: string =
  "60000000-0000-4000-8000-000000000001";
const REGIONS_SECTION_ID: string = "60000000-0000-4000-8000-000000000002";

const INCIDENT_ID: string = "50000000-0000-4000-8000-000000000001";

const API_NAME: string = "Public API";
const CHECKOUT_NAME: string = "Checkout";
const WEB_NAME: string = "Website";
const EU_EDGE_NAME: string = "EU edge";

interface StatusDefinition {
  name: string;
  color: string;
  priority: number;
  isOperationalState: boolean;
}

const STATUSES: Record<string, StatusDefinition> = {
  [OPERATIONAL_STATUS_ID]: {
    name: "Operational",
    color: "#2ab57d",
    priority: 1,
    isOperationalState: true,
  },
  [DEGRADED_STATUS_ID]: {
    name: "Degraded",
    color: "#ffbf53",
    priority: 2,
    isOperationalState: false,
  },
  [OFFLINE_STATUS_ID]: {
    name: "Offline",
    color: "#fd625e",
    priority: 3,
    isOperationalState: false,
  },
};

/*
 * ---------------------------------------------------------------------------
 * The rows.
 * ---------------------------------------------------------------------------
 */

interface TimelineRow {
  monitorId: string;
  statusId: string;
  startsAt: Date;
  endsAt: Date | null;
}

interface Transition {
  at: Date;
  statusId: string;
}

// Each row runs to the next transition; the last one is still open.
function rowsOf(
  monitor: string,
  transitions: Array<Transition>,
): Array<TimelineRow> {
  return transitions.map(
    (transition: Transition, index: number): TimelineRow => {
      const next: Transition | undefined = transitions[index + 1];

      return {
        monitorId: monitor,
        statusId: transition.statusId,
        startsAt: transition.at,
        endsAt: next ? next.at : null,
      };
    },
  );
}

// Operational, but for one spell in another status.
function spell(data: {
  monitor: string;
  statusId: string;
  from: string;
  to: string;
}): Array<TimelineRow> {
  return rowsOf(data.monitor, [
    { at: RECORDED_FROM, statusId: OPERATIONAL_STATUS_ID },
    { at: new Date(data.from), statusId: data.statusId },
    { at: new Date(data.to), statusId: OPERATIONAL_STATUS_ID },
  ]);
}

// Offline for a minute and a half every three hours, all month.
function flappingRows(): Array<TimelineRow> {
  const transitions: Array<Transition> = [
    { at: RECORDED_FROM, statusId: OPERATIONAL_STATUS_ID },
  ];

  for (
    let time: number = WINDOW_START.getTime() + HOUR_MS;
    time < NOW.getTime() - HOUR_MS;
    time += 3 * HOUR_MS
  ) {
    transitions.push(
      { at: new Date(time), statusId: OFFLINE_STATUS_ID },
      { at: new Date(time + 90 * 1000), statusId: OPERATIONAL_STATUS_ID },
    );
  }

  return rowsOf(API_MONITOR_ID, transitions);
}

const ROWS_BY_MONITOR: Dictionary<Array<TimelineRow>> = {
  [API_MONITOR_ID]: flappingRows(),
  // 01:30 EDT to 05:30 EST on 1 November, across the clocks going back.
  [CHECKOUT_MONITOR_IDS[0]!]: spell({
    monitor: CHECKOUT_MONITOR_IDS[0]!,
    statusId: OFFLINE_STATUS_ID,
    from: "2026-11-01T05:30:00.000Z",
    to: "2026-11-01T10:30:00.000Z",
  }),
  [CHECKOUT_MONITOR_IDS[1]!]: spell({
    monitor: CHECKOUT_MONITOR_IDS[1]!,
    statusId: DEGRADED_STATUS_ID,
    from: "2026-11-10T14:00:00.000Z",
    to: "2026-11-10T16:00:00.000Z",
  }),
  [CHECKOUT_MONITOR_IDS[2]!]: rowsOf(CHECKOUT_MONITOR_IDS[2]!, [
    { at: RECORDED_FROM, statusId: OPERATIONAL_STATUS_ID },
  ]),
  // 22:00 to 23:00 on 14 November in New York: the 15th in UTC.
  [WEB_MONITOR_ID]: spell({
    monitor: WEB_MONITOR_ID,
    statusId: OFFLINE_STATUS_ID,
    from: "2026-11-15T03:00:00.000Z",
    to: "2026-11-15T04:00:00.000Z",
  }),
  // 18:30 to 19:30 on 18 November in New York, across midnight in UTC.
  [EU_ROUTER_ID]: spell({
    monitor: EU_ROUTER_ID,
    statusId: OFFLINE_STATUS_ID,
    from: "2026-11-18T23:30:00.000Z",
    to: "2026-11-19T00:30:00.000Z",
  }),
};

function rowsOfMonitors(monitorIds: Array<string>): Array<TimelineRow> {
  return monitorIds.flatMap((id: string): Array<TimelineRow> => {
    return ROWS_BY_MONITOR[id] || [];
  });
}

function toTimeline(row: TimelineRow): MonitorStatusTimeline {
  const status: StatusDefinition = STATUSES[row.statusId]!;
  const monitorStatus: MonitorStatus = new MonitorStatus();
  monitorStatus.id = new ObjectID(row.statusId);
  monitorStatus.name = status.name;
  monitorStatus.priority = status.priority;
  monitorStatus.color = new ColorClass(status.color);

  const timeline: MonitorStatusTimeline = new MonitorStatusTimeline();
  timeline.monitorId = new ObjectID(row.monitorId);
  timeline.monitorStatusId = new ObjectID(row.statusId);
  timeline.monitorStatus = monitorStatus;
  timeline.startsAt = row.startsAt;

  if (row.endsAt) {
    timeline.endsAt = row.endsAt;
  }

  return timeline;
}

/*
 * ---------------------------------------------------------------------------
 * The server, stood in for.
 * ---------------------------------------------------------------------------
 */

// The monitors' rows as events over the window, in the worst status at each instant.
function worstStatusOf(monitorIds: Array<string>): Array<Event> {
  const timelines: Array<MonitorStatusTimeline> =
    rowsOfMonitors(monitorIds).map(toTimeline);
  const events: Array<MonitorEvent> = [];

  for (const id of monitorIds) {
    events.push(
      ...UptimeUtil.getMonitorEventsForId(new ObjectID(id), timelines, {
        startDate: WINDOW_START,
        endDate: NOW,
      }),
    );
  }

  return WorstStatusTimeline.merge(events, {
    downtimeMonitorStatusIds: DOWNTIME_STATUS_IDS,
  });
}

// ...cut into the zone's days.
function serverDays(monitorIds: Array<string>): Array<UptimeDayBucket> {
  const merged: Array<Event> = worstStatusOf(monitorIds);

  return DayUptimeGraphUtil.getDays({
    startDate: WINDOW_START,
    endDate: NOW,
    timezone: TIMEZONE,
  }).map((day: UptimeGraphDay): UptimeDayBucket => {
    const bucketStart: number = Math.max(
      day.startOfDay.getTime(),
      WINDOW_START.getTime(),
    );
    const bucketEnd: number = Math.min(
      day.endOfDay.getTime() + 1,
      NOW.getTime(),
    );
    const secondsByStatus: Map<string, number> = new Map<string, number>();
    let covered: number = 0;

    for (const piece of merged) {
      const from: number = Math.max(piece.startDate.getTime(), bucketStart);
      const to: number = Math.min(piece.endDate.getTime(), bucketEnd);

      if (to <= from) {
        continue;
      }

      const id: string = piece.eventStatusId.toString();
      secondsByStatus.set(
        id,
        (secondsByStatus.get(id) || 0) + (to - from) / 1000,
      );
      covered += (to - from) / 1000;
    }

    return {
      bucketStart: new Date(bucketStart),
      bucketEnd: new Date(bucketEnd),
      daySeconds: Math.round((bucketEnd - bucketStart) / 1000),
      coveredSeconds: covered,
      statusDurations: Array.from(secondsByStatus.entries()).map(
        ([id, seconds]: [string, number]): UptimeStatusDuration => {
          return { monitorStatusId: new ObjectID(id), seconds: seconds };
        },
      ),
    };
  });
}

// ...and, for a monitor group, its time down and its time recorded.
function mergedDowntimeOf(monitorIds: Array<string>): MergedDowntimeTotals {
  let coveredSeconds: number = 0;
  let downtimeSeconds: number = 0;

  for (const piece of worstStatusOf(monitorIds)) {
    const seconds: number =
      (piece.endDate.getTime() - piece.startDate.getTime()) / 1000;
    coveredSeconds += seconds;

    if (DOWNTIME_STATUS_IDS.includes(piece.eventStatusId.toString())) {
      downtimeSeconds += seconds;
    }
  }

  return { coveredSeconds, downtimeSeconds };
}

/*
 * ---------------------------------------------------------------------------
 * The page's surroundings.
 * ---------------------------------------------------------------------------
 */

let mockRespondToRead: () => HTTPResponse<JSONObject> =
  (): HTTPResponse<JSONObject> => {
    throw new Error("mockRespondToRead was not set by the test");
  };

const mockReads: Array<{ params?: JSONObject; data?: JSONObject }> = [];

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
      get: (request: { params?: JSONObject; data?: JSONObject }) => {
        mockReads.push(request);
        return Promise.resolve(mockRespondToRead());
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
  const english: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const lookUp: (key: string) => string | undefined = (
    key: string,
  ): string | undefined => {
    let node: unknown = english;

    for (const part of key.split(".")) {
      if (!node || typeof node !== "object") {
        return undefined;
      }

      node = (node as Record<string, unknown>)[part];
    }

    return typeof node === "string" ? node : undefined;
  };

  const t: (
    key: string,
    opts?: { defaultValue?: string } & Record<string, unknown>,
  ) => string = (
    key: string,
    opts?: { defaultValue?: string } & Record<string, unknown>,
  ): string => {
    let out: string = lookUp(key) ?? opts?.defaultValue ?? key;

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
  };

  return {
    initReactI18next: { type: "3rdParty", init: () => {} },
    useTranslation: () => {
      return { t: t, i18n: { resolvedLanguage: "en", language: "en" } };
    },
  };
});

/*
 * ---------------------------------------------------------------------------
 * The overview.
 * ---------------------------------------------------------------------------
 */

function objectId(value: string): JSONObject {
  return { _type: "ObjectID", value: value };
}

function color(value: string): JSONObject {
  return { _type: "Color", value: value };
}

function dateTime(value: Date): JSONObject {
  return { _type: "DateTime", value: value.toISOString() };
}

function statusJson(statusId: string): JSONObject {
  const status: StatusDefinition = STATUSES[statusId]!;

  return {
    _id: statusId,
    name: status.name,
    color: color(status.color),
    priority: status.priority,
    isOperationalState: status.isOperationalState,
  };
}

// The newest rows of every monitor on the page, up to the cap, as the server sends them.
function rowsAsSentByTheServer(): JSONArray {
  return rowsOfMonitors(ALL_MONITOR_IDS)
    .sort((a: TimelineRow, b: TimelineRow): number => {
      return b.startsAt.getTime() - a.startsAt.getTime();
    })
    .slice(0, ROW_CAP)
    .map((row: TimelineRow, index: number): JSONObject => {
      return {
        _id: `timeline-${index}`,
        monitorId: objectId(row.monitorId),
        monitorStatusId: objectId(row.statusId),
        monitorStatus: statusJson(row.statusId),
        startsAt: dateTime(row.startsAt),
        endsAt: row.endsAt ? dateTime(row.endsAt) : null,
      };
    });
}

function resourceJson(data: {
  id: string;
  name: string;
  order: number;
  showsHistory: boolean;
  monitorId?: string | undefined;
  monitorGroupId?: string | undefined;
  sectionId?: string | undefined;
  gridCell?: { row: string; column: string } | undefined;
}): JSONObject {
  const json: JSONObject = {
    _id: data.id,
    displayName: data.name,
    showCurrentStatus: true,
    showUptimePercent: true,
    uptimePercentPrecision: UptimePrecision.THREE_DECIMAL,
    showStatusHistoryChart: data.showsHistory,
    order: data.order,
  };

  if (data.monitorId) {
    json["monitorId"] = objectId(data.monitorId);
    json["monitor"] = {
      _id: data.monitorId,
      currentMonitorStatusId: objectId(OPERATIONAL_STATUS_ID),
    };
  }

  if (data.monitorGroupId) {
    json["monitorGroupId"] = objectId(data.monitorGroupId);
  }

  if (data.sectionId) {
    json["statusPageGroupId"] = objectId(data.sectionId);
  }

  if (data.gridCell) {
    json["rowAxisValue"] = data.gridCell.row;
    json["columnAxisValue"] = data.gridCell.column;
  }

  return json;
}

// status.chainflip.io's own rules, thresholds as strings as the wire has them.
const BAR_COLOR_RULES: JSONArray = [
  {
    _id: "80000000-0000-4000-8000-000000000001",
    uptimePercentGreaterThanOrEqualTo: "99.9",
    barColor: color("#46DA93"),
    order: 1,
  },
  {
    _id: "80000000-0000-4000-8000-000000000002",
    uptimePercentGreaterThanOrEqualTo: "95",
    barColor: color("#EC9F0A"),
    order: 2,
  },
  {
    _id: "80000000-0000-4000-8000-000000000003",
    uptimePercentGreaterThanOrEqualTo: "0",
    barColor: color("#F64848"),
    order: 3,
  },
];

// JSON, as the browser gets it off the wire.
function asSent(value: JSONObject): JSONObject {
  return JSON.parse(JSON.stringify(value)) as JSONObject;
}

function overviewPayload(data: {
  // the timeline rows: what a server sends a reader that does not say false.
  withRows: boolean;
  // the day buckets and merged downtime: none from a server before them.
  withDayBuckets: boolean;
  barColorRules: JSONArray;
}): JSONObject {
  const payload: JSONObject = {
    statusPage: {
      _id: STATUS_PAGE_ID,
      defaultBarColor: color("#5F5F5F"),
      // ids only, as production sends them.
      downtimeMonitorStatuses: DOWNTIME_STATUS_IDS.map(
        (statusId: string): JSONObject => {
          return { _id: statusId };
        },
      ),
      showOverallUptimePercentOnStatusPage: true,
      overallUptimePercentPrecision: UptimePrecision.TWO_DECIMAL,
      showUptimeHistoryInDays: WINDOW_DAYS,
    },
    resourceGroups: [
      {
        _id: INFRASTRUCTURE_SECTION_ID,
        name: "Infrastructure",
        order: 1,
        isExpandedByDefault: true,
        showCurrentStatus: true,
        showUptimePercent: true,
        uptimePercentPrecision: UptimePrecision.TWO_DECIMAL,
        viewMode: StatusPageGroupViewMode.List,
      },
      {
        _id: REGIONS_SECTION_ID,
        name: "Regions",
        order: 2,
        isExpandedByDefault: true,
        showCurrentStatus: true,
        showUptimePercent: true,
        uptimePercentPrecision: UptimePrecision.TWO_DECIMAL,
        viewMode: StatusPageGroupViewMode.Grid,
        rowAxisValues: "EU",
        columnAxisValues: "Edge",
      },
    ],
    statusPageResources: [
      resourceJson({
        id: "30000000-0000-4000-8000-000000000001",
        name: API_NAME,
        order: 1,
        showsHistory: true,
        monitorId: API_MONITOR_ID,
        sectionId: INFRASTRUCTURE_SECTION_ID,
      }),
      resourceJson({
        id: "30000000-0000-4000-8000-000000000002",
        name: CHECKOUT_NAME,
        order: 2,
        showsHistory: true,
        monitorGroupId: CHECKOUT_GROUP_ID,
        sectionId: INFRASTRUCTURE_SECTION_ID,
      }),
      resourceJson({
        id: "30000000-0000-4000-8000-000000000003",
        name: EU_EDGE_NAME,
        order: 3,
        showsHistory: true,
        monitorGroupId: EU_EDGE_GROUP_ID,
        sectionId: REGIONS_SECTION_ID,
        gridCell: { row: "EU", column: "Edge" },
      }),
      // its uptime, and no history.
      resourceJson({
        id: "30000000-0000-4000-8000-000000000004",
        name: WEB_NAME,
        order: 4,
        showsHistory: false,
        monitorId: WEB_MONITOR_ID,
      }),
    ],
    monitorStatuses: [
      statusJson(OPERATIONAL_STATUS_ID),
      statusJson(DEGRADED_STATUS_ID),
      statusJson(OFFLINE_STATUS_ID),
    ],
    statusPageHistoryChartBarColorRules: data.barColorRules,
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
    // declared in Checkout's outage, the night the clocks went back.
    timelineIncidents: [
      {
        _id: INCIDENT_ID,
        title: "Checkout payments failing",
        declaredAt: dateTime(new Date("2026-11-01T05:40:00.000Z")),
        monitors: [{ _id: CHECKOUT_MONITOR_IDS[0]! }],
        incidentSeverity: { name: "Major", color: color("#F64848") },
      },
    ],
    monitorsInGroup: JSONFunctions.serialize({
      [CHECKOUT_GROUP_ID]: CHECKOUT_MONITOR_IDS.map((id: string) => {
        return new ObjectID(id);
      }),
      [EU_EDGE_GROUP_ID]: [new ObjectID(EU_ROUTER_ID)],
    }),
    monitorGroupCurrentStatuses: JSONFunctions.serialize({
      [CHECKOUT_GROUP_ID]: new ObjectID(OPERATIONAL_STATUS_ID),
      [EU_EDGE_GROUP_ID]: new ObjectID(OPERATIONAL_STATUS_ID),
    }),
    overallStatus: statusJson(OPERATIONAL_STATUS_ID),
  };

  if (data.withRows) {
    payload["monitorStatusTimelines"] = rowsAsSentByTheServer();
  }

  if (data.withDayBuckets) {
    payload["uptimeDailyAggregate"] = UptimeDailyAggregateUtil.toJSON({
      monitors: ALL_MONITOR_IDS.map((id: string) => {
        return { monitorId: new ObjectID(id), buckets: serverDays([id]) };
      }),
      isComplete: true,
      completeFrom: null,
      timezone: TIMEZONE,
    });

    payload["monitorGroupUptimeDailyAggregate"] =
      MonitorGroupUptimeDailyAggregateUtil.toJSON({
        monitorGroups: [CHECKOUT_GROUP_ID, EU_EDGE_GROUP_ID].map(
          (groupId: string) => {
            return {
              monitorGroupId: new ObjectID(groupId),
              buckets: serverDays(MONITORS_IN_GROUP[groupId]!),
            };
          },
        ),
        timezone: TIMEZONE,
      });

    payload["monitorGroupMergedDowntime"] =
      MonitorGroupMergedDowntimeUtil.toJSON({
        [CHECKOUT_GROUP_ID]: mergedDowntimeOf(CHECKOUT_MONITOR_IDS),
        [EU_EDGE_GROUP_ID]: mergedDowntimeOf([EU_ROUTER_ID]),
      });
  }

  return asSent(payload);
}

/*
 * ---------------------------------------------------------------------------
 * Reading the page.
 * ---------------------------------------------------------------------------
 */

interface BarReading {
  label: string;
  hasData: string | null;
  color: string;
  className: string;
}

interface PageReading {
  // every word on the page: names, statuses, uptime figures, rollups.
  text: string;
  // every bar of every strip, in order.
  bars: Array<BarReading>;
  // the breakdown of the night the clocks went back, opened on Checkout's strip.
  nightTheClocksWentBack: string;
}

// the strip of the resource with this name.
function barsOf(name: string): Array<HTMLElement> {
  const header: HTMLElement | undefined = screen
    .getAllByTestId("status-page-resource-header")
    .find((element: HTMLElement) => {
      return element.textContent?.includes(name);
    });

  if (!header) {
    throw new Error(`No resource is named ${name}`);
  }

  const resource: HTMLElement = header.parentElement!.parentElement!;

  return within(resource).getAllByTestId("uptime-bar");
}

function barNamed(name: string, dateLabel: string): HTMLElement {
  const bar: HTMLElement | undefined = barsOf(name).find(
    (element: HTMLElement) => {
      return (element.getAttribute("aria-label") || "").startsWith(dateLabel);
    },
  );

  if (!bar) {
    throw new Error(`No bar of ${name} for ${dateLabel}`);
  }

  return bar;
}

async function readThePage(payload: JSONObject): Promise<PageReading> {
  localStorage.clear();
  mockReads.length = 0;
  mockRespondToRead = (): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(200, asSent(payload), {});
  };

  await act(async () => {
    render(<Overview pageRoute={new Route("/")} onLoadComplete={() => {}} />);
  });

  // Drawn from this overview, read once.
  expect(mockReads).toHaveLength(1);

  const reading: PageReading = {
    text: screen.getByTestId("status-page-overview").textContent || "",
    bars: screen
      .getAllByTestId("uptime-bar")
      .map((bar: HTMLElement): BarReading => {
        return {
          label: bar.getAttribute("aria-label") || "",
          hasData: bar.getAttribute("data-has-data"),
          color: bar.style.backgroundColor,
          className: bar.className,
        };
      }),
    nightTheClocksWentBack: "",
  };

  await act(async () => {
    fireEvent.click(barNamed(CHECKOUT_NAME, "Nov 1, 2026"));
  });

  reading.nightTheClocksWentBack = screen.getByRole("dialog").textContent || "";

  cleanup();

  return reading;
}

// A duration as the page writes it, its no-break spaces (#8669) folded into plain ones.
function duration(seconds: number): string {
  return OneUptimeDate.secondsToFormattedFriendlyTimeString(seconds).replace(
    /\s/g,
    " ",
  );
}

function normalizeSpaces(text: string): string {
  return text.replace(/\s/g, " ");
}

function uptimeFromBuckets(buckets: Array<UptimeDayBucket>): number {
  const percent: number | null = UptimeDailyAggregateUtil.getUptimePercent({
    buckets: buckets,
    downtimeMonitorStatusIds: DOWNTIME_STATUS_IDS,
    precision: UptimePrecision.THREE_DECIMAL,
  });

  if (percent === null) {
    throw new Error("The fixture's buckets must cover time.");
  }

  return percent;
}

describe("A status page drawn without its timeline rows (#12393)", () => {
  const navigate: typeof Navigation.navigate = Navigation.navigate;

  beforeEach(() => {
    localStorage.clear();
    mockReads.length = 0;
    StatusPageUtil.setStatusPageId(new ObjectID(STATUS_PAGE_ID));
    window.history.replaceState({}, "", "/");
    Navigation.navigate = (): void => {};
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    Navigation.navigate = navigate;
  });

  test("the fixture: a month in New York with the clocks going back in it, and the row cap cutting through it", () => {
    expect(OneUptimeDate.getCurrentTimezone()).toBe(TIMEZONE);

    // A day for every day of the window, 1 November an hour longer.
    const days: Array<UptimeDayBucket> = serverDays([API_MONITOR_ID]);
    expect(days).toHaveLength(WINDOW_DAYS + 1);
    expect(
      days
        .find((bucket: UptimeDayBucket) => {
          return bucket.daySeconds === 25 * 60 * 60;
        })
        ?.bucketStart.toISOString(),
    ).toBe("2026-11-01T04:00:00.000Z");

    // The rows the server sends reach back less than half the window.
    const sent: JSONArray = rowsAsSentByTheServer();
    expect(sent).toHaveLength(ROW_CAP);
    const oldestSent: string = (
      sent[sent.length - 1]!["startsAt"] as JSONObject
    )["value"] as string;
    expect(NOW.getTime() - new Date(oldestSent).getTime()).toBeLessThan(
      (WINDOW_DAYS / 2) * DAY_MS,
    );
  });

  test("asks for its overview without the rows", async () => {
    await readThePage(
      overviewPayload({
        withRows: false,
        withDayBuckets: true,
        barColorRules: [],
      }),
    );

    expect(mockReads[0]!.params).toEqual({
      timezone: TIMEZONE,
      [StatusPageOverviewTimelines.PARAMETER]:
        StatusPageOverviewTimelines.LEAVE_OUT,
    });
  });

  describe.each([
    { colours: "of the statuses", barColorRules: [] as JSONArray },
    { colours: "of the page's bar rules", barColorRules: BAR_COLOR_RULES },
  ])(
    "with the bars in the colours $colours",
    (data: { colours: string; barColorRules: JSONArray }) => {
      test("draws the same page from the day buckets alone as with the rows beside them", async () => {
        const withRows: PageReading = await readThePage(
          overviewPayload({
            withRows: true,
            withDayBuckets: true,
            barColorRules: data.barColorRules,
          }),
        );
        const withoutRows: PageReading = await readThePage(
          overviewPayload({
            withRows: false,
            withDayBuckets: true,
            barColorRules: data.barColorRules,
          }),
        );

        expect(withoutRows.text).toBe(withRows.text);
        expect(withoutRows.bars).toEqual(withRows.bars);
        expect(withoutRows.nightTheClocksWentBack).toBe(
          withRows.nightTheClocksWentBack,
        );
      });

      test("and the page drawn without them has every day and every figure", async () => {
        const page: PageReading = await readThePage(
          overviewPayload({
            withRows: false,
            withDayBuckets: true,
            barColorRules: data.barColorRules,
          }),
        );

        // A bar for every day on each strip, every one of them measured.
        expect(page.bars.length).toBeGreaterThanOrEqual(2 * (WINDOW_DAYS + 1));
        expect(page.bars.length % (WINDOW_DAYS + 1)).toBe(0);

        for (const bar of page.bars) {
          expect(bar.hasData).toBe("true");
          expect(bar.label).not.toContain("no data");
        }

        // Each resource's uptime, from its buckets.
        const text: string = normalizeSpaces(page.text);

        for (const buckets of [
          serverDays([API_MONITOR_ID]),
          serverDays(CHECKOUT_MONITOR_IDS),
          serverDays([WEB_MONITOR_ID]),
        ]) {
          expect(text).toContain(`${uptimeFromBuckets(buckets)}% uptime`);
        }

        // The night the clocks went back: five hours of Checkout Offline, and the incident.
        expect(normalizeSpaces(page.nightTheClocksWentBack)).toContain(
          duration(5 * 60 * 60),
        );
        expect(page.nightTheClocksWentBack).toContain(
          "Checkout payments failing",
        );
      });
    },
  );

  test("the comparison sees the rows wherever the page draws from them: with no day buckets, the page without its rows is not the same", async () => {
    const withRows: PageReading = await readThePage(
      overviewPayload({
        withRows: true,
        withDayBuckets: false,
        barColorRules: [],
      }),
    );
    const withoutRows: PageReading = await readThePage(
      overviewPayload({
        withRows: false,
        withDayBuckets: false,
        barColorRules: [],
      }),
    );

    expect(withoutRows.bars).not.toEqual(withRows.bars);
    expect(withoutRows.text).not.toBe(withRows.text);

    // Drawn from the rows, the days they reach are measured; without them, none is.
    expect(
      withRows.bars.some((bar: BarReading) => {
        return bar.hasData === "true";
      }),
    ).toBe(true);
    expect(
      withoutRows.bars.every((bar: BarReading) => {
        return bar.hasData === "false";
      }),
    ).toBe(true);
  });
});
