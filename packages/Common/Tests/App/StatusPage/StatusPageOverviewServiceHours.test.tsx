/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import { fireEvent, render, screen, within } from "@testing-library/react";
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
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import { UptimeDayBucket } from "../../../Types/StatusPage/UptimeDailyAggregate";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
import Navigation from "../../../UI/Utils/Navigation";
import UptimeDailyAggregateUtil from "../../../Utils/StatusPage/UptimeDailyAggregateUtil";
import Overview from "../../../../App/FeatureSet/StatusPage/src/Pages/Overview/Overview";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import wordsShown from "../../Helpers/WordsShown";

/*
 * A STATUS PAGE MEASURED DURING SERVICE HOURS (#1599), end to end through the
 * real Overview page: a shop that is open on weekdays from 09:00 to 17:00.
 *
 * One line over the resources says which hours the page's uptime is of. The
 * weekend is drawn as closed, and says so, instead of as two perfect days or
 * two days without data. A page measured around the clock draws what it
 * always did, and says nothing of hours; nor does a page that shows no
 * uptime at all.
 */

// A Monday noon. The strip starts seven days before it.
const NOW: Date = new Date("2026-10-26T12:00:00.000Z");
const HISTORY_IN_DAYS: number = 7;
const HOUR: number = 3600;
const HOUR_IN_MS: number = HOUR * 1000;

const STATUS_PAGE_ID: string = "15990000-0000-4000-8000-000000000001";
const RESOURCE_ID: string = "15990000-0000-4000-8000-000000000002";
const MONITOR_ID: string = "15990000-0000-4000-8000-000000000003";
const OPERATIONAL_ID: string = "15990000-0000-4000-8000-000000000004";
const OFFLINE_ID: string = "15990000-0000-4000-8000-000000000005";

let mockRespondToRead: () => HTTPResponse<JSONObject> =
  (): HTTPResponse<JSONObject> => {
    throw new Error("mockRespondToRead was not set by the test");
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
      get: () => {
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

// The real page chrome renders breadcrumbs, which need a router.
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

// The status page's own English words, as a visitor reads them.
jest.mock("react-i18next", () => {
  const english: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/StatusPage/src/Locales/en.json",
  ) as Record<string, unknown>;

  const lookUp: (key: string, isFlatKey: boolean) => string | undefined = (
    key: string,
    isFlatKey: boolean,
  ): string | undefined => {
    const path: Array<string> = isFlatKey ? [key] : key.split(".");
    let node: unknown = english;

    for (const part of path) {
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
  };

  return {
    initReactI18next: {
      type: "3rdParty",
      init: () => {},
    },
    useTranslation: () => {
      return {
        t: t,
        i18n: { resolvedLanguage: "en", language: "en" },
      };
    },
  };
});

function objectId(value: string): JSONObject {
  return { _type: "ObjectID", value: value };
}

function color(value: string): JSONObject {
  return { _type: "Color", value: value };
}

const OPERATIONAL: JSONObject = {
  _id: OPERATIONAL_ID,
  name: "Operational",
  color: color("#2ab57d"),
  priority: 1,
  isOperationalState: true,
};

const OFFLINE: JSONObject = {
  _id: OFFLINE_ID,
  name: "Offline",
  color: color("#fd625e"),
  priority: 3,
  isOperationalState: false,
};

/*
 * One day as the server measured it: `openHours` of it are service hours, and
 * `downHours` of those the tills were offline.
 */
function dayOf(data: {
  start: string;
  end: string;
  openHours: number;
  downHours?: number;
}): UptimeDayBucket {
  const start: Date = new Date(data.start);
  const end: Date = new Date(data.end);
  const downHours: number = data.downHours || 0;
  const bucket: UptimeDayBucket = {
    bucketStart: start,
    bucketEnd: end,
    daySeconds: (end.getTime() - start.getTime()) / 1000,
    coveredSeconds: data.openHours * HOUR,
    serviceSeconds: data.openHours * HOUR,
    statusDurations: [],
  };

  if (data.openHours > downHours) {
    bucket.statusDurations.push({
      monitorStatusId: new ObjectID(OPERATIONAL_ID),
      seconds: (data.openHours - downHours) * HOUR,
    });
  }

  if (downHours) {
    bucket.statusDurations.push({
      monitorStatusId: new ObjectID(OFFLINE_ID),
      seconds: downHours * HOUR,
    });
  }

  return bucket;
}

function wholeDay(
  date: string,
  hours: { openHours: number; downHours?: number },
): UptimeDayBucket {
  const start: Date = new Date(`${date}T00:00:00.000Z`);

  return dayOf({
    start: start.toISOString(),
    end: new Date(start.getTime() + 24 * HOUR_IN_MS).toISOString(),
    ...hours,
  });
}

// Forty hours open, one of them down: 97.5%.
const OPENING_HOURS: Array<UptimeDayBucket> = [
  dayOf({
    start: "2026-10-19T12:00:00.000Z",
    end: "2026-10-20T00:00:00.000Z",
    openHours: 5,
  }),
  wholeDay("2026-10-20", { openHours: 8 }),
  wholeDay("2026-10-21", { openHours: 8 }),
  wholeDay("2026-10-22", { openHours: 8, downHours: 1 }),
  wholeDay("2026-10-23", { openHours: 8 }),
  wholeDay("2026-10-24", { openHours: 0 }),
  wholeDay("2026-10-25", { openHours: 0 }),
  dayOf({
    start: "2026-10-26T00:00:00.000Z",
    end: NOW.toISOString(),
    openHours: 3,
  }),
];

// The same week of a shop that never closes, and was never down.
const AROUND_THE_CLOCK: Array<UptimeDayBucket> = OPENING_HOURS.map(
  (bucket: UptimeDayBucket): UptimeDayBucket => {
    return {
      bucketStart: bucket.bucketStart,
      bucketEnd: bucket.bucketEnd,
      daySeconds: bucket.daySeconds,
      coveredSeconds: bucket.daySeconds,
      statusDurations: [
        {
          monitorStatusId: new ObjectID(OPERATIONAL_ID),
          seconds: bucket.daySeconds,
        },
      ],
    };
  },
);

// And one that was down for an hour on the Thursday.
const AN_HOUR_DOWN: Array<UptimeDayBucket> = AROUND_THE_CLOCK.map(
  (bucket: UptimeDayBucket): UptimeDayBucket => {
    return bucket.bucketStart.toISOString().startsWith("2026-10-22")
      ? {
          ...bucket,
          statusDurations: [
            {
              monitorStatusId: new ObjectID(OPERATIONAL_ID),
              seconds: 23 * HOUR,
            },
            { monitorStatusId: new ObjectID(OFFLINE_ID), seconds: HOUR },
          ],
        }
      : bucket;
  },
);

// Left out by a server from before the upgrade, or told as empty by one after.
const NEVER_SET: Array<[string, JSONObject]> = [
  ["left out", {}],
  [
    "told as empty",
    {
      serviceHours: null,
      serviceHoursTimezone: null,
      serviceHoursHolidayCalendarId: null,
    },
  ],
];

// What the server tells every visitor of the page's hours.
const TOLD: JSONObject = {
  serviceHours: WorkingHours.getDefaultHours({
    timezone: "Europe/London",
    now: NOW,
  }).toJSON(),
  serviceHoursTimezone: "Europe/London",
};

function serve(data: {
  statusPage?: JSONObject | undefined;
  showsUptime?: boolean | undefined;
  buckets?: Array<UptimeDayBucket> | undefined;
}): void {
  const showsUptime: boolean = data.showsUptime !== false;
  const payload: JSONObject = {
    statusPage: {
      _id: STATUS_PAGE_ID,
      defaultBarColor: color("#5F5F5F"),
      downtimeMonitorStatuses: [{ _id: OFFLINE_ID }],
      showOverallUptimePercentOnStatusPage: false,
      showUptimeHistoryInDays: HISTORY_IN_DAYS,
      ...data.statusPage,
    },
    resourceGroups: [],
    statusPageResources: [
      {
        _id: RESOURCE_ID,
        displayName: "Tills",
        showCurrentStatus: true,
        showUptimePercent: showsUptime,
        uptimePercentPrecision: UptimePrecision.ONE_DECIMAL,
        showStatusHistoryChart: showsUptime,
        order: 1,
        monitorId: objectId(MONITOR_ID),
        monitor: {
          _id: MONITOR_ID,
          currentMonitorStatusId: objectId(OPERATIONAL_ID),
        },
      },
    ],
    monitorStatuses: [OPERATIONAL, OFFLINE],
    monitorStatusTimelines: [],
    uptimeDailyAggregate: UptimeDailyAggregateUtil.toJSON({
      monitors: [
        {
          monitorId: new ObjectID(MONITOR_ID),
          buckets: data.buckets || OPENING_HOURS,
        },
      ],
      isComplete: true,
      completeFrom: null,
      timezone: "UTC",
    }),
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
    notMonitoredResourceIds: [],
    overallStatus: OPERATIONAL,
  };

  mockRespondToRead = (): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(200, payload, {});
  };
}

async function renderOverview(): Promise<void> {
  await act(async () => {
    render(<Overview pageRoute={new Route("/")} onLoadComplete={() => {}} />);
  });
}

function labelOf(bar: HTMLElement): string {
  return bar.getAttribute("aria-label") || "";
}

function barOf(day: string): HTMLElement {
  return screen
    .getAllByTestId("uptime-bar")
    .find((bar: HTMLElement): boolean => {
      return labelOf(bar).startsWith(day);
    })!;
}

function noteText(): string {
  return (screen.getByTestId("service-hours-note").textContent || "").replace(
    /\u2060/g,
    "",
  );
}

describe("Status page overview - uptime measured during service hours", () => {
  const navigate: typeof Navigation.navigate = Navigation.navigate;

  beforeEach(() => {
    localStorage.clear();
    StatusPageUtil.setStatusPageId(new ObjectID(STATUS_PAGE_ID));
    window.history.replaceState({}, "", "/");
    Navigation.navigate = (): void => {};
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false);
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
    Navigation.navigate = navigate;
  });

  test("one line over the resources says which hours the uptime is of", async () => {
    serve({ statusPage: TOLD });
    await renderOverview();

    expect(noteText()).toBe(
      "Uptime is measured during service hours: Mon–Fri 09:00–17:00 (Europe/London)",
    );
  });

  test("it says that holidays are left out", async () => {
    serve({ statusPage: { ...TOLD, serviceHoursExceptHolidays: true } });
    await renderOverview();

    expect(noteText()).toBe(
      "Uptime is measured during service hours: Mon–Fri 09:00–17:00 (Europe/London), except on holidays",
    );
  });

  test("the uptime is of the hours it is open, not of the whole days around them", async () => {
    serve({ statusPage: TOLD });
    await renderOverview();

    // One hour of forty. Of the seven days it would be 99.4%.
    expect(screen.getByTestId("status-page-resource-header")).toHaveTextContent(
      "97.5%",
    );
  });

  test("the weekend is drawn as closed, and every day it was open is not", async () => {
    serve({ statusPage: TOLD });
    await renderOverview();

    expect(
      screen
        .getAllByTestId("uptime-bar")
        .filter((bar: HTMLElement): boolean => {
          return bar.dataset["outsideServiceHours"] === "true";
        })
        .map(labelOf),
    ).toEqual([
      "Oct 24, 2026: outside service hours",
      "Oct 25, 2026: outside service hours",
    ]);
    expect(labelOf(barOf("Oct 22, 2026"))).toBe("Oct 22, 2026: 87.5% uptime");
  });

  test("a closed day opens on what it is", async () => {
    serve({ statusPage: TOLD });
    await renderOverview();

    await act(async () => {
      fireEvent.click(barOf("Oct 25, 2026"));
    });

    expect(
      within(screen.getByRole("dialog")).getByTestId(
        "uptime-day-outside-service-hours",
      ),
    ).toHaveTextContent("Outside service hours");
  });

  test("a page measured around the clock says nothing of hours, and closes no day", async () => {
    serve({ buckets: AROUND_THE_CLOCK });
    await renderOverview();

    expect(screen.queryByTestId("service-hours-note")).toBeNull();
    expect(
      document.querySelectorAll('[data-outside-service-hours="true"]'),
    ).toHaveLength(0);
    expect(labelOf(barOf("Oct 25, 2026"))).toBe("Oct 25, 2026: 100% uptime");
  });

  /*
   * All the words of the page and of one of its days, as they were on the day
   * before service hours came: this test passed on that day's sources too.
   */
  test.each(NEVER_SET)(
    "a page that never had service hours (%s) shows not one word more than before them",
    async (_name: string, columns: JSONObject) => {
      serve({
        statusPage: { ...columns, showOverallUptimePercentOnStatusPage: true },
        buckets: AN_HOUR_DOWN,
      });
      await renderOverview();

      expect(wordsShown(document.body)).toEqual([
        "All Resources are Operational",
        "1 service operating normally",
        "Last 7 days",
        "99.4% uptime",
        "Updated now",
        "Refresh",
        "Tills",
        "99.4% uptime",
        "Uptime history for the last 7 days",
        "Oct 19, 2026: 100% uptime",
        "Oct 20, 2026: 100% uptime",
        "Oct 21, 2026: 100% uptime",
        "Oct 22, 2026: 95.83% uptime",
        "Oct 23, 2026: 100% uptime",
        "Oct 24, 2026: 100% uptime",
        "Oct 25, 2026: 100% uptime",
        "Oct 26, 2026: 100% uptime",
        "7 days ago",
        "Today",
      ]);

      await act(async () => {
        fireEvent.click(barOf("Oct 22, 2026"));
      });

      expect(wordsShown(screen.getByRole("dialog"))).toEqual([
        "Oct 22, 2026",
        "Close",
        "Close",
        "Uptime",
        "95.83",
        "%",
        "Offline",
        "1 hour",
        "Operational",
        "23 hours",
        "No incidents",
        "No incidents were reported on this day.",
        "Close",
      ]);
    },
  );

  test("a page that shows no uptime has no line about its hours", async () => {
    serve({ statusPage: TOLD, showsUptime: false });
    await renderOverview();

    expect(screen.getByText("Tills")).toBeInTheDocument();
    expect(screen.queryByTestId("service-hours-note")).toBeNull();
  });

  test("the overall uptime alone is reason enough for the line", async () => {
    serve({
      statusPage: { ...TOLD, showOverallUptimePercentOnStatusPage: true },
      showsUptime: false,
    });
    await renderOverview();

    expect(noteText()).toContain("Mon–Fri 09:00–17:00");
  });
});
