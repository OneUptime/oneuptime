/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { tickOnTheInterval } from "./SlowLoadHarness";
import { flush } from "./TimeRangeZoomPageHarness";

/*
 * #12476: THE IOT FLEET OVERVIEW SHOWS THE RANGE PICKED LAST.
 *
 * Picking a range while an earlier golden load was still running started a
 * second load beside it, and whichever landed last painted the tiles: when
 * the range the reader left was the slower one, its numbers showed under the
 * range in the picker. The first load to land also stopped Refresh spinning
 * while the newer one was still running. The page keeps only its newest
 * load, as the Kubernetes, Host, Docker, Podman, VMware and Proxmox
 * overviews do.
 *
 * The page is rendered with its golden aggregates (devices up, battery,
 * signal) parked until a test answers them, load by load.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

interface ParkedAggregate {
  metricName: string;
  startTimestamp: Date;
  resolve: (answer: unknown) => void;
  reject: (error: Error) => void;
}

// Every golden aggregate the page asked for, in the order it asked.
const mockParked: Array<ParkedAggregate> = [];

// What the page last handed its Refresh control.
const mockRefreshControl: { isRefreshing: boolean | undefined } = {
  isRefreshing: undefined,
};

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: () => {
        return Promise.resolve({
          _id: "0193c0de-7777-4aaa-8bbb-000000012476",
          name: "field-sensors",
          otelCollectorStatus: "connected",
          lastSeenAt: new Date("2026-12-03T11:59:00.000Z"),
          agentVersion: "0.9.1",
          deviceCount: 4,
          onlineDeviceCount: 4,
        });
      },
      getList: () => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
      },
      count: () => {
        return Promise.resolve(0);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (call: {
        aggregateBy: { query: { name: string }; startTimestamp: Date };
      }) => {
        return new Promise(
          (resolve: (answer: unknown) => void, reject: (e: Error) => void) => {
            mockParked.push({
              metricName: call.aggregateBy.query.name,
              startTimestamp: call.aggregateBy.startTimestamp,
              resolve,
              reject,
            });
          },
        );
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: unknown): string => {
        return String((error as Error)?.message || error);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getLastParamAsObjectID: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("0193c0de-7777-4aaa-8bbb-000000012476");
      },
      getLastParamAsString: (): string => {
        return "";
      },
      navigate: (): void => {},
      isOnThisPage: (): boolean => {
        return false;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("10000000-0000-4000-8000-000000012476");
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceActivity/ResourceActivityCards",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

// The hero's Refresh control: its picker, a Refresh button and its spinner.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/AutoRefreshControl",
  () => {
    const ReactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    return {
      __esModule: true,
      default: (props: {
        isRefreshing: boolean;
        onManualRefresh: () => void;
        timeRangePicker: React.ReactNode;
      }) => {
        mockRefreshControl.isRefreshing = props.isRefreshing;
        return ReactModule.createElement(
          "div",
          null,
          props.timeRangePicker,
          ReactModule.createElement(
            "button",
            { type: "button", onClick: props.onManualRefresh },
            "Refresh",
          ),
        );
      },
    };
  },
);

// The range picker: one click picks the past day.
jest.mock(
  "../../../UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker",
  () => {
    const ReactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    return {
      __esModule: true,
      default: (props: { onChange: (value: unknown) => void }) => {
        const { default: TimeRangeType } = jest.requireActual(
          "../../../Types/Time/TimeRange",
        ) as { default: { PAST_ONE_DAY: string } };
        return ReactModule.createElement(
          "button",
          {
            type: "button",
            onClick: () => {
              props.onChange({ range: TimeRangeType.PAST_ONE_DAY });
            },
          },
          "Pick the past day",
        );
      },
    };
  },
);

import IoTFleetOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/IoT/View/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

const DEVICES: Array<string> = ["dev-a", "dev-b", "dev-c", "dev-d"];

interface Figures {
  // The devices whose latest iot_device_up is 1.
  online: Array<string>;
  battery: number;
}

// Each load's three aggregates, by the window it asked for, oldest first.
function loads(): Array<Array<ParkedAggregate>> {
  const byStart: Map<number, Array<ParkedAggregate>> = new Map();

  for (const parked of mockParked) {
    const start: number = new Date(parked.startTimestamp).getTime();
    byStart.set(start, [...(byStart.get(start) || []), parked]);
  }

  return Array.from(byStart.values());
}

function answer(load: Array<ParkedAggregate>, figures: Figures): void {
  expect(load).toHaveLength(3);

  for (const parked of load) {
    const value: (device: string) => number = (device: string): number => {
      if (parked.metricName === "iot_device_up") {
        return figures.online.includes(device) ? 1 : 0;
      }
      return parked.metricName === "iot_battery_percent"
        ? figures.battery
        : -60;
    };

    parked.resolve({
      data: DEVICES.map((device: string) => {
        return {
          timestamp: new Date("2026-12-03T11:59:00.000Z"),
          value: value(device),
          attributes: { "device.id": device, device_id: "" },
        };
      }),
    });
  }
}

function fail(load: Array<ParkedAggregate>, message: string): void {
  for (const parked of load) {
    parked.reject(new Error(message));
  }
}

async function openThePage(): Promise<void> {
  render(<IoTFleetOverview {...PAGE_PROPS} />);
  await flush();
  // The first load, for the default range.
  expect(loads()).toHaveLength(1);
}

async function pickThePastDay(): Promise<void> {
  fireEvent.click(screen.getByRole("button", { name: "Pick the past day" }));
  await flush();
  // A second load, for the past day, beside the first.
  expect(loads()).toHaveLength(2);
}

// Whether the page shows `text`: a tile's figure, or an error.
function shows(text: string): boolean {
  return screen.queryAllByText(text).length > 0;
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readDashboardLocale("en") } },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  jest.useFakeTimers({ doNotFake: ["nextTick", "setImmediate"] });
  jest.setSystemTime(NOW);
  tickOnTheInterval();
  window.localStorage.clear();
  mockParked.length = 0;
  mockRefreshControl.isRefreshing = undefined;
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("the IoT fleet overview, when a range is picked while a load is running", () => {
  test("the two loads ask for their own windows", async () => {
    await openThePage();
    await pickThePastDay();

    const [first, second] = loads() as [
      Array<ParkedAggregate>,
      Array<ParkedAggregate>,
    ];
    const windowMinutes: (load: Array<ParkedAggregate>) => number = (
      load: Array<ParkedAggregate>,
    ): number => {
      return (
        (NOW.getTime() - new Date(load[0]!.startTimestamp).getTime()) / 60_000
      );
    };

    // The default past half hour, then the past day.
    expect(windowMinutes(first)).toBe(30);
    expect(windowMinutes(second)).toBe(24 * 60);
  });

  test("the range the reader left, answering last, does not paint over the range picked", async () => {
    await openThePage();
    await pickThePastDay();
    const [first, second] = loads() as [
      Array<ParkedAggregate>,
      Array<ParkedAggregate>,
    ];

    answer(second, { online: ["dev-a", "dev-b", "dev-c"], battery: 80 });
    await flush();

    expect(shows("3/4")).toBe(true);
    expect(shows("80.0%")).toBe(true);

    // The past half hour's load lands late: one device online, a low battery.
    answer(first, { online: ["dev-a"], battery: 20 });
    await flush();

    expect(shows("3/4")).toBe(true);
    expect(shows("80.0%")).toBe(true);
    expect(shows("1/4")).toBe(false);
    expect(shows("20.0%")).toBe(false);
  });

  test("Refresh keeps spinning until the newest load lands, not the first", async () => {
    await openThePage();
    await pickThePastDay();
    const [first, second] = loads() as [
      Array<ParkedAggregate>,
      Array<ParkedAggregate>,
    ];

    expect(mockRefreshControl.isRefreshing).toBe(true);

    answer(first, { online: ["dev-a"], battery: 20 });
    await flush();

    // The range the reader left landed: still waiting for the one picked.
    expect(mockRefreshControl.isRefreshing).toBe(true);
    expect(shows("1/4")).toBe(false);

    answer(second, { online: ["dev-a", "dev-b", "dev-c"], battery: 80 });
    await flush();

    expect(mockRefreshControl.isRefreshing).toBe(false);
    expect(shows("3/4")).toBe(true);
  });

  test("the range the reader left, failing late, shows no error over the range picked", async () => {
    await openThePage();
    await pickThePastDay();
    const [first, second] = loads() as [
      Array<ParkedAggregate>,
      Array<ParkedAggregate>,
    ];

    answer(second, { online: ["dev-a", "dev-b", "dev-c"], battery: 80 });
    await flush();
    fail(first, "The past half hour timed out");
    await flush();

    expect(shows("The past half hour timed out")).toBe(false);
    expect(shows("3/4")).toBe(true);
  });

  test("the range picked, failing, says so, though the range left answered after it", async () => {
    await openThePage();
    await pickThePastDay();
    const [first, second] = loads() as [
      Array<ParkedAggregate>,
      Array<ParkedAggregate>,
    ];

    fail(second, "The past day timed out");
    await flush();
    answer(first, { online: ["dev-a"], battery: 20 });
    await flush();

    expect(shows("The past day timed out")).toBe(true);
    expect(shows("1/4")).toBe(false);
    expect(mockRefreshControl.isRefreshing).toBe(false);
  });

  test("with one load at a time, it paints as before", async () => {
    await openThePage();

    answer(loads()[0]!, { online: ["dev-a", "dev-b"], battery: 55 });
    await flush();

    expect(shows("2/4")).toBe(true);
    expect(shows("55.0%")).toBe(true);
    expect(mockRefreshControl.isRefreshing).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await flush();

    expect(mockRefreshControl.isRefreshing).toBe(true);
    // The same window again: the page's only load in flight.
    const refreshed: Array<ParkedAggregate> = mockParked.slice(3);
    answer(refreshed, { online: ["dev-a"], battery: 50 });
    await flush();

    expect(shows("1/4")).toBe(true);
    expect(shows("50.0%")).toBe(true);
    expect(mockRefreshControl.isRefreshing).toBe(false);
  });
});
