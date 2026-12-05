import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE PUBLIC DASHBOARD'S AUTO-REFRESH WAITS FOR ITS WIDGETS' READS (#12438).
 *
 * The real public DashboardViewPage on a five-second auto-refresh. Its
 * canvas is a stand-in that sends one read through the browser's API
 * client each time the refresh count it is handed changes, as a widget
 * does; the server answers each read after as long as the test says. A
 * public dashboard is what a wall screen shows, and it refreshed the same
 * way the dashboard did: every tick sent the board's reads again, whatever
 * was still in flight.
 */

jest.setTimeout(120000);

const READ_URL_TEXT: string = "https://oneuptime.test/api/widget-read";

const apiPostMock: MockFunction = getJestMockFunction();

// The public dashboard's own client: how the page reads the board.
jest.mock("../../../../App/FeatureSet/PublicDashboard/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): unknown => {
        return apiPostMock(...args);
      },
      getDefaultHeaders: (): Record<string, string> => {
        return {};
      },
      getFriendlyErrorMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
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
        loadAllMetricsTypes: async (): Promise<{
          metricTypes: Array<unknown>;
        }> => {
          return { metricTypes: [] };
        },
      },
    };
  },
);

// The canvas: one read for each refresh count it is handed, in an effect.
jest.mock(
  "../../../../App/FeatureSet/PublicDashboard/src/Components/DashboardCanvas",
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
      default: (props: { refreshTick?: number }): ReactElement => {
        reactModule.useEffect(() => {
          apiModule.default
            .post({
              url: urlModule.default.fromString(
                "https://oneuptime.test/api/widget-read",
              ),
              data: { refreshTick: props.refreshTick ?? 0 },
            })
            .catch(() => {
              return undefined;
            });
        }, [props.refreshTick]);

        return reactModule.createElement("div", {
          "data-testid": "mock-dashboard-canvas",
          "data-refresh-tick": String(props.refreshTick ?? 0),
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/PublicDashboard/src/Components/ThemeMenu",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-theme-menu" />;
      },
    };
  },
);

jest.mock("../../../UI/Components/Date/RangeStartAndEndDateView", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <div data-testid="mock-time-range-picker">Past 1 hour</div>;
    },
  };
});

import type BaseAPIType from "../../../UI/Utils/API/API";
import type URLType from "../../../Types/API/URL";
import CoreAPI, { APIFetchOptions } from "../../../Utils/API";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardViewConfig, {
  AutoRefreshInterval,
} from "../../../Types/Dashboard/DashboardViewConfig";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import DashboardViewPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardViewPage";

const DASHBOARD_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222223",
);

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/PublicDashboard/src/Locales",
);

async function createI18nForTest(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ) as Record<string, string>,
      },
    },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });

  return instance;
}

function dashboardAnswer(): HTTPResponse<JSONObject> {
  const config: DashboardViewConfig = {
    _type: ObjectType.DashboardViewConfig,
    heightInDashboardUnits: 6,
    refreshInterval: AutoRefreshInterval.FIVE_SECONDS,
    components: [
      {
        _type: ObjectType.DashboardComponent,
        componentId: new ObjectID("33333333-3333-4333-8333-333333333333"),
        componentType: DashboardComponentType.Text,
        topInDashboardUnits: 0,
        leftInDashboardUnits: 0,
        widthInDashboardUnits: 6,
        heightInDashboardUnits: 3,
        minWidthInDashboardUnits: 1,
        minHeightInDashboardUnits: 1,
        arguments: { text: "Healthy" },
      },
    ],
  } as unknown as DashboardViewConfig;

  return new HTTPResponse<JSONObject>(
    200,
    {
      name: "Production API",
      pageTitle: "Production API",
      dashboardViewConfig: JSONFunctions.serialize(
        config as unknown as JSONObject,
      ),
    },
    {},
  );
}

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

async function flushPromises(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await Promise.resolve();
  }
}

async function advance(ms: number, stepMs: number = 250): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    await act(async () => {
      jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
      await flushPromises();
    });
  }
}

async function openBoard(): Promise<void> {
  const i18nInstance: i18n = await createI18nForTest();

  jest.useFakeTimers();
  server.startedAtMs = Date.now();

  render(
    <I18nextProvider i18n={i18nInstance}>
      <DashboardViewPage dashboardId={DASHBOARD_ID} />
    </I18nextProvider>,
  );

  await advance(500, 50);
  expect(screen.getByTestId("mock-dashboard-canvas")).toBeInTheDocument();
}

// The reads the board's refreshes sent: all but the first draw's.
function refreshReads(): Array<SentRead> {
  return server.reads.slice(1);
}

beforeEach(() => {
  apiPostMock.mockReset();
  apiPostMock.mockResolvedValue(dashboardAnswer());
  window.localStorage.clear();
  window.history.replaceState(null, "", "/public-dashboard/board");

  server.readTimeMs = 1000;
  server.reads = [];

  jest.spyOn(CoreAPI, "fetch").mockImplementation(((
    options: APIFetchOptions,
  ): Promise<HTTPResponse<JSONObject>> => {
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
  window.history.replaceState(null, "", "/");
});

describe("a public dashboard on a five-second auto-refresh", () => {
  test("whose reads take 12 seconds: no refresh is sent while the last one's read is in flight", async () => {
    server.readTimeMs = 12000;

    await openBoard();
    await advance(60000);

    const reads: Array<SentRead> = refreshReads();

    // Every tick used to send one: about twelve in a minute.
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

    await openBoard();
    await advance(60000);

    // A tick every 4.5 to 5.5 seconds (±10%): ten to thirteen in a minute.
    expect(refreshReads().length).toBeGreaterThanOrEqual(10);
    expect(refreshReads().length).toBeLessThanOrEqual(13);
  });
});
