import { act, cleanup, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React from "react";

/*
 * THE DASHBOARD'S AUTO-REFRESH WAITS FOR ITS WIDGETS' READS (#12438).
 *
 * The real DashboardViewer against a fake dashboard API, on a five-second
 * auto-refresh. Its canvas is a stand-in that sends one read through the
 * browser's API client each time the refresh count it is handed changes,
 * as a widget does; the server answers each read after as long as the
 * test says. Before, the board's refresh returned nothing: with reads
 * slower than the interval, every tick sent the board's reads again on top
 * of the ones still in flight. Now no refresh is sent while the last one's
 * reads are on their way back; a board whose reads are quick refreshes on
 * every tick, as before, and Refresh now reads at once.
 */

jest.setTimeout(120000);

const DASHBOARD_ID: string = "44444444-4444-4444-8444-444444444445";
const READ_URL_TEXT: string = "https://oneuptime.test/api/widget-read";

const serverState: { dashboardViewConfig: JSONObject | null } = {
  dashboardViewConfig: null,
};

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (): Promise<JSONObject> => {
        return Promise.resolve({
          dashboardViewConfig: JSON.parse(
            JSON.stringify(serverState.dashboardViewConfig),
          ),
          name: "Checkout overview",
          description: "Requests, latency and errors",
        });
      },
      updateById: (): Promise<void> => {
        return Promise.resolve();
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        loadAllMetricsTypes: () => {
          return Promise.resolve({ metricTypes: [], telemetryAttributes: [] });
        },
        getTelemetryAttributes: () => {
          return Promise.resolve([]);
        },
        getTelemetryAttributeValues: () => {
          return Promise.resolve([]);
        },
      },
    };
  },
);

// The canvas: one read for each refresh count it is handed, in an effect.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/Index",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    const apiModule: { default: typeof BaseAPIType } = jest.requireActual(
      "../../../UI/Utils/API/API",
    ) as { default: typeof BaseAPIType };
    const urlModule: { default: typeof URLType } = jest.requireActual(
      "../../../Types/API/URL",
    ) as { default: typeof URLType };

    return {
      __esModule: true,
      getDashboardWidgetBoxId: (componentId: string): string => {
        return `dashboard-component-${componentId}`;
      },
      default: (props: { refreshTick?: number | undefined }) => {
        reactModule.useEffect(() => {
          apiModule.default
            .post({
              url: urlModule.default.fromString(
                "https://oneuptime.test/api/widget-read",
              ),
              data: { refreshTick: props.refreshTick || 0 },
            })
            .catch(() => {
              return undefined;
            });
        }, [props.refreshTick]);

        return reactModule.createElement("div", {
          "data-testid": "canvas-stub",
          "data-refresh-tick": String(props.refreshTick || 0),
        });
      },
    };
  },
);

import type BaseAPIType from "../../../UI/Utils/API/API";
import type URLType from "../../../Types/API/URL";
import CoreAPI, { APIFetchOptions } from "../../../Utils/API";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardViewConfig, {
  AutoRefreshInterval,
} from "../../../Types/Dashboard/DashboardViewConfig";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import TimeRange from "../../../Types/Time/TimeRange";
import DashboardTextComponentUtil from "../../../Utils/Dashboard/Components/DashboardTextComponent";
import RememberedChoice from "../../../UI/Utils/RememberedChoice";
import DashboardViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardView";

interface SentRead {
  sentAtMs: number;
  answeredAtMs: number | null;
}

const server: {
  startedAtMs: number;
  readTimeMs: number;
  reads: Array<SentRead>;
} = {
  startedAtMs: 0,
  readTimeMs: 1000,
  reads: [],
};

function now(): number {
  return Date.now() - server.startedAtMs;
}

function seed(): void {
  const value: DashboardViewConfig = {
    _type: ObjectType.DashboardViewConfig,
    components: [DashboardTextComponentUtil.getDefaultComponent()],
    heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
    timeRange: TimeRange.PAST_ONE_HOUR,
    refreshInterval: AutoRefreshInterval.FIVE_SECONDS,
  };

  serverState.dashboardViewConfig = JSON.parse(
    JSON.stringify(value),
  ) as JSONObject;
}

async function flushPromises(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await Promise.resolve();
  }
}

async function advance(ms: number, stepMs: number = 100): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    await act(async () => {
      jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
      await flushPromises();
    });
  }
}

async function openBoard(isPlayback: boolean): Promise<void> {
  render(
    <DashboardViewer
      dashboardId={new ObjectID(DASHBOARD_ID)}
      isPlayback={isPlayback}
    />,
  );

  await advance(500, 50);
  expect(screen.getByTestId("canvas-stub")).toBeInTheDocument();
}

// The reads the board's refreshes sent: all but the first draw's.
function refreshReads(): Array<SentRead> {
  return server.reads.slice(1);
}

beforeEach(() => {
  jest.useFakeTimers();
  window.localStorage.clear();
  RememberedChoice.clearHeldForThisPage();
  window.history.replaceState({}, "", "/dashboard/p/dashboards");
  seed();

  server.startedAtMs = Date.now();
  server.readTimeMs = 1000;
  server.reads = [];

  jest.spyOn(CoreAPI, "fetch").mockImplementation(((
    options: APIFetchOptions,
  ): Promise<HTTPResponse<JSONObject>> => {
    // Anything else the page asks for answers at once.
    if (options.url.toString() !== READ_URL_TEXT) {
      return Promise.resolve(new HTTPResponse<JSONObject>(200, {}, {}));
    }

    const read: SentRead = { sentAtMs: now(), answeredAtMs: null };
    server.reads.push(read);

    return new Promise<HTTPResponse<JSONObject>>(
      (resolve: (value: HTTPResponse<JSONObject>) => void) => {
        setTimeout(() => {
          read.answeredAtMs = now();
          resolve(new HTTPResponse<JSONObject>(200, {}, {}));
        }, server.readTimeMs);
      },
    );
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  window.localStorage.clear();
  RememberedChoice.clearHeldForThisPage();
});

describe("a dashboard on a five-second auto-refresh", () => {
  test("whose reads take 12 seconds: no refresh is sent while the last one's read is in flight", async () => {
    server.readTimeMs = 12000;

    await openBoard(true);
    await advance(60000, 250);

    const reads: Array<SentRead> = refreshReads();

    /*
     * Every tick used to send one: about twelve in a minute, three in
     * flight at once. Now one every third tick, 13.5 to 16.5 seconds apart.
     */
    expect(reads.length).toBeGreaterThanOrEqual(3);
    expect(reads.length).toBeLessThanOrEqual(5);

    for (let index: number = 1; index < reads.length; index++) {
      expect(reads[index]!.sentAtMs).toBeGreaterThan(
        reads[index - 1]!.answeredAtMs as number,
      );
    }
  });

  test("whose reads take a second: a refresh on every tick, as before", async () => {
    server.readTimeMs = 1000;

    await openBoard(true);
    await advance(60000, 250);

    // A tick every 4.5 to 5.5 seconds (±10%): ten to thirteen in a minute.
    expect(refreshReads().length).toBeGreaterThanOrEqual(10);
    expect(refreshReads().length).toBeLessThanOrEqual(13);
  });

  test("on its own page, Refresh now reads at once, even while a refresh's read is in flight", async () => {
    server.readTimeMs = 12000;

    await openBoard(false);
    // The first auto-refresh, at about 5 seconds: its read is in flight.
    await advance(6000, 250);
    expect(refreshReads()).toHaveLength(1);

    await act(async () => {
      screen.getByLabelText("Refresh now").click();
      await flushPromises();
    });

    expect(refreshReads()).toHaveLength(2);
    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-refresh-tick",
      "2",
    );
  });
});
