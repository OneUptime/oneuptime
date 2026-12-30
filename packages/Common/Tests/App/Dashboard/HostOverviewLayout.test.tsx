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
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import i18next from "i18next";
import path from "path";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { settle } from "./HostTooltipHarness";
import { isGrownByLegend } from "../../../UI/Components/Charts/Utils/UseLegendGrowth";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import { MonitorRecommendationContext } from "../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";

/*
 * A host's Overview, rendered for real with its data layer mocked, as its
 * UI review read it:
 *
 *   - the Filesystem tile names the fullest mount the way the host wrote
 *     it, so /var/lib/postgresql keeps its leading slash on a Persian page
 *     (it read "var/lib/postgresql/");
 *   - the load tile turns amber once there is more work than cores and
 *     never red, as the rules call a high load one to look at - it was red
 *     beside an amber "15-minute load" in the host's Needs attention;
 *   - a host OneUptime installed the collector on, waiting for its first
 *     metrics, says Starting in its hero, as its Hosts row and the card
 *     under the hero do - it said an amber Disconnected;
 *   - Host alerts follow what the host is doing (tiles, charts,
 *     Filesystems) and come before its Details: ten rows above the charts
 *     pushed them a screen down.
 */

const MODEL_ID: string = "84858d6c-1111-4aaa-8bbb-000000000002";
const GIB: number = 1024 * 1024 * 1024;

const getItemMock: MockFunction = getJestMockFunction();
const aggregateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (...args: Array<unknown>) => {
        return aggregateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: unknown) => {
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
        return new ObjectIDType("84858d6c-1111-4aaa-8bbb-000000000002");
      },
      navigate: () => {},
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
        return new ObjectIDType("10000000-0000-4000-8000-000000000001");
      },
    },
  };
});

// What each chart was handed: its y axis says Up and Down for availability.
const lineChartMock: MockFunction = getJestMockFunction();

// Recharts has nothing to measure under jsdom; the chart body is not under test.
jest.mock("../../../UI/Components/Charts/Line/LineChart", () => {
  return {
    __esModule: true,
    default: (props: unknown) => {
      lineChartMock(props);
      return <div data-testid="line-chart" />;
    },
  };
});

// Covered by their own suites: each fetches what it shows.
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

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/AutoRefreshControl",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

interface CapturedAlertsCardProps {
  testId: string;
  templateIds: Array<string>;
  context?: MonitorRecommendationContext | undefined;
}

const alertsCardCalls: Array<CapturedAlertsCardProps> = [];

// Where the alerts card sits is what this suite reads, not what it loads.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourcePart/ResourcePartAlertsCard",
  () => {
    return {
      __esModule: true,
      default: (props: CapturedAlertsCardProps) => {
        alertsCardCalls.push(props);
        return <div data-testid={props.testId}>Host alerts</div>;
      },
    };
  },
);

import HostOverview, {
  HOST_OVERVIEW_TILES_GRID_CLASS_NAME,
  getHostOverviewAlertRecommendationContext,
  getHostOverviewAlertTemplateIds,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/View/Overview";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

type Row = {
  timestamp: Date;
  value: number;
  attributes?: Record<string, string>;
};

interface AggregateCall {
  aggregateBy: {
    query: { name: string; attributes: Record<string, string> };
  };
}

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * 60_000);
}

function perMinute(
  value: () => number,
  attributes?: Record<string, string>,
): Array<Row> {
  const rows: Array<Row> = [];

  for (let minute: number = 29; minute >= 0; minute--) {
    rows.push({
      timestamp: minutesAgo(minute),
      value: value(),
      ...(attributes ? { attributes } : {}),
    });
  }

  return rows;
}

function mountRows(
  mountpoint: string,
  usedGib: number,
  freeGib: number,
): Array<Row> {
  const attributes: Record<string, string> = {
    mountpoint: mountpoint,
    device: "/dev/nvme0n1p2",
    type: "ext4",
  };
  return [
    ...perMinute(
      () => {
        return usedGib * GIB;
      },
      { ...attributes, state: "used" },
    ),
    ...perMinute(
      () => {
        return freeGib * GIB;
      },
      { ...attributes, state: "free" },
    ),
  ];
}

// A host whose 1-minute load is `load` on four cores and /var is 96% full.
function rowsWithLoad(load: number): (call: AggregateCall) => Array<Row> {
  return (call: AggregateCall): Array<Row> => {
    switch (call.aggregateBy.query.name) {
      case "system.cpu.utilization":
        return perMinute(() => {
          return 0.2;
        });
      case "system.memory.utilization":
        return perMinute(() => {
          return 0.5;
        });
      case "system.cpu.load_average.1m":
        return perMinute(() => {
          return load;
        });
      case "system.processes.count":
        return perMinute(() => {
          return 3;
        });
      case "system.filesystem.usage":
        return [...mountRows("/", 30, 70), ...mountRows("/var", 96, 4)];
      case "oneuptime.host.heartbeat":
        return perMinute(() => {
          return 2;
        });
      default:
        return [];
    }
  };
}

function reportingHost(): Record<string, unknown> {
  return {
    _id: MODEL_ID,
    name: "db-01",
    hostIdentifier: "db-01",
    otelCollectorStatus: "connected",
    lastSeenAt: new Date(),
    cpuCores: 4,
    totalMemoryBytes: 16 * GIB,
    osType: "linux",
  };
}

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

// A tile, found by its title: the card that holds it (the tiles come first).
function tile(title: string): HTMLElement {
  const heading: HTMLElement = screen.getAllByText(title, {
    selector: "span.uppercase",
  })[0]!;
  return heading.closest("div.rounded-xl") as HTMLElement;
}

// The tile's progress bar: the coloured line under its number.
function tileBar(title: string): HTMLElement {
  return tile(title).querySelector(".h-1\\.5.rounded-full.transition-all")!;
}

async function renderOverview(): Promise<void> {
  render(<HostOverview {...PAGE_PROPS} />);
  await settle();
}

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function readLocale(language: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as Record<string, string>;
}

const PERSIAN: Record<string, string> = readLocale("fa");

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      fa: { translation: PERSIAN },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  jest.useFakeTimers();
  getItemMock.mockReset();
  aggregateMock.mockReset();
  lineChartMock.mockReset();
});

afterEach(async () => {
  cleanup();
  jest.useRealTimers();
  await act(async () => {
    await i18next.changeLanguage("en");
  });
});

describe("the Filesystem tile", () => {
  test("names the fullest mount the way the host wrote it", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const sublabel: HTMLElement = tile("Filesystem").querySelector(
      '[data-testid="golden-metric-tile-sublabel"]',
    )!;
    // The fullest mount, not the largest: /var at 96%, not / at 30%.
    expect(sublabel).toHaveTextContent("/var");
    // Read in its own direction: a slash stays at its start on a Persian page.
    expect(sublabel.querySelector("bdi")).not.toBeNull();
    expect(sublabel.querySelector("bdi")).toHaveTextContent("/var");
  });

  test("the other tiles' sublabels are sentences, not set apart", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    for (const title of ["CPU", "Memory", "Load avg (1m)"]) {
      const sublabel: HTMLElement = tile(title).querySelector(
        '[data-testid="golden-metric-tile-sublabel"]',
      )!;
      expect({ title, bdi: sublabel.querySelector("bdi") }).toEqual({
        title,
        bdi: null,
      });
    }
  });
});

describe("the load tile", () => {
  test.each([
    // [1-minute load on 4 cores, the bar's colour]
    [1, "bg-emerald-500"],
    [3.8, "bg-emerald-500"],
    [4.4, "bg-amber-500"],
    [10.35, "bg-amber-500"],
    [40, "bg-amber-500"],
  ])(
    "a load of %s on four cores draws a %s bar - amber past the cores, never red",
    async (load: number, colour: string) => {
      getItemMock.mockResolvedValue(reportingHost());
      aggregateMock.mockImplementation((call: unknown) => {
        return Promise.resolve({
          data: rowsWithLoad(load)(call as AggregateCall),
        });
      });

      await renderOverview();

      const bar: HTMLElement = tileBar("Load avg (1m)");
      expect(bar).toHaveClass(colour);
      expect(bar).not.toHaveClass("bg-red-500");
    },
  );
});

describe("the hero's connection pill", () => {
  test("a host OneUptime installed the collector on says Starting while its first metrics are on their way", async () => {
    getItemMock.mockResolvedValue({
      ...reportingHost(),
      otelCollectorStatus: "disconnected",
      lastSeenAt: null,
      collectorInstanceUid: "uid-db-01",
      collectorRegisteredAt: minutesAgo(2),
      createdAt: minutesAgo(2),
    });
    aggregateMock.mockResolvedValue({ data: [] });

    await renderOverview();

    const pill: HTMLElement = screen.getByTestId("host-hero-connection");
    expect(pill).toHaveTextContent("Starting");
    expect(pill).toHaveAttribute("data-starting", "true");
    expect(pill.className).toContain("bg-blue-50");
    // It pulses, as the Hosts list's Starting does, for anyone who allows motion.
    expect(pill.querySelector(".motion-safe\\:animate-ping")).not.toBeNull();
    // And says no health yet.
    expect(screen.queryByTestId("host-hero-health")).toBeNull();
  });

  test("once the ten minutes are over without data, it says Disconnected again", async () => {
    getItemMock.mockResolvedValue({
      ...reportingHost(),
      otelCollectorStatus: "disconnected",
      lastSeenAt: null,
      collectorInstanceUid: "uid-db-01",
      collectorRegisteredAt: minutesAgo(25),
      createdAt: minutesAgo(25),
    });
    aggregateMock.mockResolvedValue({ data: [] });

    await renderOverview();

    const pill: HTMLElement = screen.getByTestId("host-hero-connection");
    expect(pill).toHaveTextContent("Disconnected");
    expect(pill).not.toHaveAttribute("data-starting");
  });

  test("a host whose collector was set up by hand says Disconnected, as its card explains", async () => {
    getItemMock.mockResolvedValue({
      ...reportingHost(),
      otelCollectorStatus: "disconnected",
      lastSeenAt: null,
      createdAt: minutesAgo(2),
    });
    aggregateMock.mockResolvedValue({ data: [] });

    await renderOverview();

    expect(screen.getByTestId("host-hero-connection")).toHaveTextContent(
      "Disconnected",
    );
  });

  test("a reporting host says Connected, and never pulses", async () => {
    getItemMock.mockResolvedValue({
      ...reportingHost(),
      collectorInstanceUid: "uid-db-01",
      collectorRegisteredAt: minutesAgo(2),
    });
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const pill: HTMLElement = screen.getByTestId("host-hero-connection");
    expect(pill).toHaveTextContent("Connected");
    expect(pill.querySelector(".motion-safe\\:animate-ping")).toBeNull();
  });
});

describe("the tiles", () => {
  /*
   * At 1024 beside the side menu five tiles a row left each some 110px,
   * and their titles broke inside the word ("MEMO RY", "PROC ESSES"):
   * three a row from lg and five from xl, as a Proxmox cluster's page.
   */
  test("lay out three a row from lg and five only from xl", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const grid: HTMLElement = tile("CPU").parentElement as HTMLElement;
    expect(grid.className).toBe(HOST_OVERVIEW_TILES_GRID_CLASS_NAME);
    expect(grid).toHaveClass("lg:grid-cols-3");
    expect(grid).toHaveClass("xl:grid-cols-5");
    expect(grid).not.toHaveClass("lg:grid-cols-5");
  });
});

describe("the availability chart, in the reader's language", () => {
  /*
   * Its y axis said Up and Down in English on every page, and the line
   * over it "Per-bucket presence of host heartbeats" in thirteen
   * languages.
   */
  test("says Up and Down, and what it shows, in Persian", async () => {
    await act(async () => {
      await i18next.changeLanguage("fa");
    });
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const availability: {
      yAxis: { options: { formatter: (v: number) => string } };
    } = lineChartMock.mock.calls
      .map((call: Array<unknown>) => {
        return call[0] as {
          yAxis: { options: { formatter: (v: number) => string } };
        };
      })
      .find(
        (props: {
          yAxis: { options: { formatter: (v: number) => string } };
        }): boolean => {
          return props.yAxis.options.formatter(0) !== "0%";
        },
      )!;

    expect(PERSIAN["Up"]).not.toBe("Up");
    expect(availability.yAxis.options.formatter(100)).toBe(PERSIAN["Up"]);
    expect(availability.yAxis.options.formatter(0)).toBe(PERSIAN["Down"]);
    expect(availability.yAxis.options.formatter(50)).toBe("50%");

    const line: string =
      PERSIAN[
        "Whether metrics arrived from this host, over the selected time range"
      ]!;
    expect(line).not.toBe(
      "Whether metrics arrived from this host, over the selected time range",
    );
    expect(screen.getByText(line)).toBeInTheDocument();
  });
});

describe("the order of the page", () => {
  test("Host alerts come after the Filesystems table and before Host Details", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const filesystems: HTMLElement = screen.getByText("Filesystems", {
      selector: "h2, h3, span, div",
    });
    const alerts: HTMLElement = screen.getByTestId("host-alerts");
    // The one card of what the host reported, as its Settings card is titled.
    const details: HTMLElement = await screen.findByText("Host Details", {
      selector: "h2, h3, span, div",
    });
    const charts: HTMLElement = screen.getAllByTestId("line-chart")[0]!;

    const follows: (a: Node, b: Node) => boolean = (
      a: Node,
      b: Node,
    ): boolean => {
      return Boolean(
        a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING,
      );
    };

    expect(follows(charts, alerts)).toBe(true);
    expect(follows(filesystems, alerts)).toBe(true);
    expect(follows(alerts, details)).toBe(true);
  });
});

/*
 * The charts grow with their legends (#7125): a chart whose legend wraps,
 * the Network chart's In and Out in German beside the side menu, grows by
 * its lines instead of squeezing its plot, so its card grows; each card is a
 * column with its chart at its foot, so a row of cards grows to its tallest
 * and the plots and time axes still line up under the hover line they share.
 */
describe("the charts", () => {
  test("each chart sits at the foot of a card that is a column", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const charts: Array<HTMLElement> = screen.getAllByTestId("line-chart");

    // Availability, then CPU, Memory, Disk space and Network.
    expect(charts.length).toBeGreaterThanOrEqual(5);

    for (const chart of charts) {
      const foot: HTMLElement = chart.parentElement!;
      const card: HTMLElement = foot.parentElement!;

      expect(foot).toHaveClass("mt-auto");
      expect(card).toHaveClass("flex", "flex-col", "rounded-xl");
    }
  });

  test("nothing keeps a chart to its 180px box: a legend that wraps grows it", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const drawn: Array<{
      heightInPx?: number;
      growsWhenLegendWraps?: boolean;
    }> = lineChartMock.mock.calls.map((call: Array<unknown>) => {
      return call[0] as { heightInPx?: number; growsWhenLegendWraps?: boolean };
    });

    expect(drawn.length).toBeGreaterThan(0);

    for (const props of drawn) {
      expect(props.heightInPx).toBe(180);
      expect(
        isGrownByLegend({
          growsWhenLegendWraps: props.growsWhenLegendWraps,
          showLegend: true,
        }),
      ).toBe(true);
    }
  });
});

describe("Android host overview", () => {
  test("surfaces Battery and Temperature tiles and charts, explains missing CPU, and omits server-only process fields", async () => {
    const androidHost: Record<string, unknown> = {
      ...reportingHost(),
      name: "ESP-ID-KIOSK1",
      hostIdentifier: "esp-id-kiosk1",
      osType: "android",
      osVersion: "Android Version 14 (Build UP1A.231005.007 API level 34)",
      processCount: null,
    };
    getItemMock.mockResolvedValue(androidHost);
    aggregateMock.mockImplementation((call: unknown) => {
      const c: AggregateCall = call as AggregateCall;
      switch (c.aggregateBy.query.name) {
        case "system.cpu.utilization":
          return Promise.resolve({ data: [] });
        case "system.memory.utilization":
          return Promise.resolve({
            data: perMinute(() => {
              return 0.45;
            }),
          });
        case "system.filesystem.usage":
          return Promise.resolve({ data: mountRows("/data", 20, 80) });
        case "oneuptime.host.heartbeat":
          return Promise.resolve({
            data: perMinute(() => {
              return 1;
            }),
          });
        case "hw.battery.charge":
          return Promise.resolve({
            data: perMinute(() => {
              return 0.84;
            }),
          });
        case "android.battery.plugged":
          return Promise.resolve({
            data: perMinute(() => {
              return 1;
            }),
          });
        case "hw.temperature":
          return Promise.resolve({
            data: perMinute(() => {
              return 34.5;
            }),
          });
        case "android.thermal.status":
          return Promise.resolve({
            data: perMinute(() => {
              return 2;
            }),
          });
        default:
          return Promise.resolve({ data: [] });
      }
    });

    await renderOverview();

    // Battery and Temperature tiles replace Load avg (1m) and Processes.
    expect(screen.getByText("84.0%")).toBeInTheDocument();
    expect(screen.getByText("Plugged in")).toBeInTheDocument();
    expect(screen.getByText("34.5 °C")).toBeInTheDocument();
    expect(screen.getByText("Moderate")).toBeInTheDocument();
    expect(
      screen.getByText("Unavailable without device owner"),
    ).toBeInTheDocument();

    expect(screen.queryByText("Load avg (1m)")).toBeNull();
    expect(screen.queryByText("Processes")).toBeNull();

    // Power and thermal chart section is drawn alongside Resource usage.
    expect(
      screen.getByTestId("host-android-power-thermal-charts"),
    ).toBeInTheDocument();
    expect(screen.getAllByTestId("line-chart")).toHaveLength(7);

    // Server-only cached process count is left out of Host Details.
    expect(screen.queryByText("Process Count (cached)")).toBeNull();
  });

  test("Linux hosts never query Android battery/thermal metrics or render the Power and thermal section", async () => {
    getItemMock.mockResolvedValue(reportingHost());
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });

    await renderOverview();

    const queriedMetrics: Array<string> = aggregateMock.mock.calls.map(
      (call: Array<unknown>): string => {
        return (call[0] as AggregateCall).aggregateBy.query.name;
      },
    );
    expect(queriedMetrics).not.toContain("hw.battery.charge");
    expect(queriedMetrics).not.toContain("android.battery.plugged");
    expect(queriedMetrics).not.toContain("hw.temperature");
    expect(queriedMetrics).not.toContain("android.thermal.status");
    expect(
      screen.queryByTestId("host-android-power-thermal-charts"),
    ).toBeNull();
  });

  test("Host alerts on Overview only include templates matching the host's operating system and platform", async () => {
    const linuxContext: MonitorRecommendationContext =
      getHostOverviewAlertRecommendationContext({
        osType: "linux",
        latestCpuPercent: 40,
      });
    const linuxTemplates: Array<string> =
      getHostOverviewAlertTemplateIds(linuxContext);
    expect(linuxTemplates).toHaveLength(10);
    expect(linuxTemplates).toContain("host-systemd-unit-failed");
    expect(linuxTemplates).not.toContain("host-windows-service-stopped");

    const windowsContext: MonitorRecommendationContext =
      getHostOverviewAlertRecommendationContext({
        osType: "windows",
        latestCpuPercent: 25,
      });
    const windowsTemplates: Array<string> =
      getHostOverviewAlertTemplateIds(windowsContext);
    expect(windowsTemplates).toHaveLength(8);
    expect(windowsTemplates).toContain("host-windows-service-stopped");
    expect(windowsTemplates).not.toContain("host-systemd-unit-failed");
    expect(windowsTemplates).not.toContain("host-running-out-of-inodes");
    expect(windowsTemplates).not.toContain("host-high-processes");

    const macTemplates: Array<string> = getHostOverviewAlertTemplateIds(
      getHostOverviewAlertRecommendationContext({ osType: "darwin" }),
    );
    expect(macTemplates).toHaveLength(9);
    expect(macTemplates).not.toContain("host-systemd-unit-failed");
    expect(macTemplates).not.toContain("host-windows-service-stopped");

    const bmcContext: MonitorRecommendationContext =
      getHostOverviewAlertRecommendationContext({
        osType: "linux",
        collectionProtocol: HostCollectionProtocol.Redfish,
      });
    expect(bmcContext.hostIsBareMetalBmc).toBe(true);
    expect(getHostOverviewAlertTemplateIds(bmcContext)).not.toContain(
      "host-windows-service-stopped",
    );

    // Live render: Linux host passes Linux context and 10 templates to ResourcePartAlertsCard.
    alertsCardCalls.length = 0;
    getItemMock.mockResolvedValue({ ...reportingHost(), osType: "linux" });
    aggregateMock.mockImplementation((call: unknown) => {
      return Promise.resolve({
        data: rowsWithLoad(1)(call as AggregateCall),
      });
    });
    await renderOverview();
    const linuxCall: CapturedAlertsCardProps | undefined =
      alertsCardCalls[alertsCardCalls.length - 1];
    expect(linuxCall?.context?.hostOsType).toBe("linux");
    expect(linuxCall?.templateIds).toEqual(linuxTemplates);

    // Live render: Windows host passes Windows context and Windows templates to ResourcePartAlertsCard.
    cleanup();
    alertsCardCalls.length = 0;
    getItemMock.mockResolvedValue({ ...reportingHost(), osType: "windows" });
    await renderOverview();
    const windowsCall: CapturedAlertsCardProps | undefined =
      alertsCardCalls[alertsCardCalls.length - 1];
    expect(windowsCall?.context?.hostOsType).toBe("windows");
    expect(windowsCall?.templateIds).toEqual(windowsTemplates);
  });
});
