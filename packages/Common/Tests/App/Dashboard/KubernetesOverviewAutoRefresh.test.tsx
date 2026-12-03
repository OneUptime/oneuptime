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
import {
  AUTO_REFRESH_MS,
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";
import { flush } from "./TimeRangeZoomPageHarness";

/*
 * #12426: THE KUBERNETES CLUSTER OVERVIEW'S AUTO-REFRESH.
 *
 * Every tick reads every section again - the golden metrics (several
 * analytics aggregates and when OneUptime was not receiving), the inventory
 * summary, what needs attention, the top pods, the recent warnings and the
 * details card - about 17 reads. It ran on a setInterval of its own: on and
 * on while the tab was hidden (an engineer's cluster page left open for
 * days: about 25,000 reads a day), in step with every tab opened with it,
 * and a new round on every tick whether or not the last one had landed.
 *
 * It now runs on useAutoRefresh. The page is drawn whole with its data
 * sources stood in for, each read written to a ledger by the section it
 * belongs to:
 *
 *   - each tick reads every section once, and flips the details card;
 *   - with the tab hidden for ten minutes it reads nothing at all; shown
 *     again, it reads exactly one round at once, then on its interval;
 *   - a round slower than the interval is never overlapped: the ticks while
 *     it runs read nothing, and the one after it has landed reads again;
 *   - the person's interval is kept under the page's own name, as before.
 */

const STORAGE_KEY: string = "kubernetes-overview-auto-refresh-interval";

/*
 * Every read the page makes, by what it reads: "summary", "attention",
 * "gaps", "aggregate", "top-pods", "node-memory", "warnings", "cluster",
 * or "post:<route>" for any other app API read. While `holdAggregates` is
 * set, the analytics aggregates wait until a test lets them answer.
 */
const mockLedger: {
  reads: Array<string>;
  holdAggregates: boolean;
  held: Array<() => void>;
} = { reads: [], holdAggregates: false, held: [] };

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getLastParamAsObjectID: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("0193c0de-7777-4aaa-8bbb-000000000007");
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

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (request: { url?: unknown }) => {
        const url: string = String(request?.url || "");
        if (url.includes("/kubernetes-resource/needs-attention/")) {
          mockLedger.reads.push("attention");
          return Promise.resolve({
            data: { findings: [], isTruncated: false },
          });
        }
        if (url.endsWith("/receiving-gaps")) {
          mockLedger.reads.push("gaps");
          return Promise.resolve({ data: { gaps: [] } });
        }
        if (url.includes("/kubernetes-resource/inventory-summary/")) {
          mockLedger.reads.push("summary");
          return Promise.resolve({
            data: {
              nodeCount: 2,
              podCount: 4,
              namespaceCount: 2,
              podPhaseCounts: {
                running: 4,
                pending: 0,
                failed: 0,
                succeeded: 0,
              },
              nodeReadyCounts: { ready: 2, notReady: 0 },
            },
          });
        }
        mockLedger.reads.push(`post:${url}`);
        return Promise.resolve({ data: {} });
      },
      getFriendlyMessage: (error: unknown) => {
        return String((error as Error)?.message || error);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: () => {
        mockLedger.reads.push("cluster");
        return Promise.resolve({
          name: "production-us-east",
          clusterIdentifier: "production-us-east-1",
          otelCollectorStatus: "connected",
          lastSeenAt: new Date(),
        });
      },
      getList: () => {
        mockLedger.reads.push("list");
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
      },
      count: () => {
        mockLedger.reads.push("count");
        return Promise.resolve(0);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

// Two nodes, one row each a minute for the last half hour.
function mockPerNodeRows(value: number): Array<Record<string, unknown>> {
  const rows: Array<Record<string, unknown>> = [];
  for (let minute: number = 29; minute >= 0; minute--) {
    const timestamp: Date = new Date(
      Math.floor(Date.now() / 60_000) * 60_000 - minute * 60_000,
    );
    for (const node of ["node-a", "node-b"]) {
      rows.push({
        timestamp: timestamp,
        value: value,
        attributes: { "resource.k8s.node.name": node },
      });
    }
  }
  return rows;
}

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (call: { aggregateBy?: { query?: { name?: string } } }) => {
        const name: string = call?.aggregateBy?.query?.name || "";
        mockLedger.reads.push("aggregate");
        const answer: { data: Array<Record<string, unknown>> } = {
          data: name === "k8s.node.allocatable_cpu" ? mockPerNodeRows(4) : [],
        };
        if (name === "k8s.node.cpu.utilization") {
          answer.data = mockPerNodeRows(1);
        }
        if (mockLedger.holdAggregates) {
          return new Promise((resolve: (value: unknown) => void) => {
            mockLedger.held.push(() => {
              resolve(answer);
            });
          });
        }
        return Promise.resolve(answer);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesResourceUtils",
  () => {
    const actual: {
      default: {
        formatCpuValue: (value: number | null) => string;
        formatMemoryValue: (bytes: number | null) => string;
      };
    } = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesResourceUtils",
    ) as {
      default: {
        formatCpuValue: (value: number | null) => string;
        formatMemoryValue: (bytes: number | null) => string;
      };
    };

    return {
      __esModule: true,
      default: {
        formatCpuValue: actual.default.formatCpuValue,
        formatMemoryValue: actual.default.formatMemoryValue,
        fetchResourceListWithMemory: () => {
          mockLedger.reads.push("top-pods");
          return Promise.resolve([]);
        },
        fetchNodeAllocatableMemory: () => {
          mockLedger.reads.push("node-memory");
          return Promise.resolve(new Map<string, number>());
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesObjectFetcher",
  () => {
    return {
      __esModule: true,
      ...(jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesObjectFetcher",
      ) as Record<string, unknown>),
      fetchClusterWarningEvents: () => {
        mockLedger.reads.push("warnings");
        return Promise.resolve([]);
      },
    };
  },
);

function mockStandIn(testId: string): {
  __esModule: boolean;
  default: (props: { refreshToken?: number; refresher?: boolean }) => unknown;
} {
  return {
    __esModule: true,
    default: (props: { refreshToken?: number; refresher?: boolean }) => {
      return React.createElement("div", {
        "data-testid": testId,
        "data-refresh-token": String(props.refreshToken ?? ""),
        "data-refresher": String(Boolean(props.refresher)),
      });
    },
  };
}

// The cards with suites of their own, which read on their own refresh token.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceActivity/ResourceActivityCards",
  () => {
    return mockStandIn("activity-cards");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityConnections/ResourceSecurityCard",
  () => {
    return mockStandIn("security-card");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/KubernetesCostOverviewCard",
  () => {
    return mockStandIn("cost-card");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OpenStack/Part/OpenStackPlacementOfHost",
  () => {
    return {
      __esModule: true,
      OpenStackPlacementOfKubernetesCluster: () => {
        return null;
      },
    };
  },
);

// The details card re-reads Last Seen and Agent Version when this flips.
jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return mockStandIn("details-card");
});

// The hero's control, as the page hands it the interval and its setter.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/AutoRefreshControl",
  () => {
    return {
      __esModule: true,
      default: (props: {
        autoRefreshInterval: string;
        onAutoRefreshIntervalChange: (interval: string) => void;
        onManualRefresh: () => void;
      }) => {
        return React.createElement(
          "div",
          {
            "data-testid": "auto-refresh",
            "data-interval": props.autoRefreshInterval,
          },
          React.createElement(
            "button",
            {
              type: "button",
              onClick: () => {
                props.onAutoRefreshIntervalChange("1m");
              },
            },
            "Every minute",
          ),
          React.createElement(
            "button",
            {
              type: "button",
              onClick: () => {
                props.onAutoRefreshIntervalChange("off");
              },
            },
            "Off",
          ),
          React.createElement(
            "button",
            { type: "button", onClick: props.onManualRefresh },
            "Refresh now",
          ),
        );
      },
    };
  },
);

jest.mock(
  "../../../UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

// Recharts has nothing to measure under jsdom; a chart's axes are not under test.
jest.mock("../../../UI/Components/Charts/Line/LineChart", () => {
  return {
    __esModule: true,
    default: () => {
      return <div data-testid="line-chart" />;
    },
  };
});

import KubernetesClusterOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

// What one round reads of each section the auto-refresh is there for.
interface Round {
  summary: number;
  attention: number;
  warnings: number;
  topPods: number;
  nodeMemory: number;
  gaps: number;
  aggregates: number;
}

function countOf(read: string): number {
  return mockLedger.reads.filter((each: string): boolean => {
    return each === read;
  }).length;
}

function readSinceCleared(): Round {
  return {
    summary: countOf("summary"),
    attention: countOf("attention"),
    warnings: countOf("warnings"),
    topPods: countOf("top-pods"),
    nodeMemory: countOf("node-memory"),
    gaps: countOf("gaps"),
    aggregates: countOf("aggregate"),
  };
}

// What one round reads, as the page read it when it opened.
let oneRound: Round;

function detailsRefresher(): string {
  return (
    screen.getByTestId("details-card").getAttribute("data-refresher") || ""
  );
}

function shownInterval(): string {
  return screen.getByTestId("auto-refresh").getAttribute("data-interval") || "";
}

async function mount(): Promise<void> {
  render(<KubernetesClusterOverview {...PAGE_PROPS} />);
  await flush();
  await screen.findAllByTestId("line-chart");
  await flush();
  oneRound = readSinceCleared();
  mockLedger.reads.length = 0;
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
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-11-16T12:00:00.000Z"));
  tickOnTheInterval();
  window.localStorage.clear();
  mockLedger.reads.length = 0;
  mockLedger.holdAggregates = false;
  mockLedger.held.length = 0;
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
  window.localStorage.clear();
});

describe("the Kubernetes cluster overview's auto-refresh", () => {
  test("opening the page reads every section once", async () => {
    await mount();

    const { aggregates, ...sections }: Round = oneRound;
    expect(sections).toEqual({
      summary: 1,
      attention: 1,
      warnings: 1,
      topPods: 1,
      nodeMemory: 1,
      gaps: 1,
    });
    // How many the golden metrics and the top pods take is theirs to say.
    expect(aggregates).toBeGreaterThan(0);
  });

  test("each tick reads every section again, once, and the details card with them", async () => {
    await mount();
    const details: string = detailsRefresher();

    await advance(AUTO_REFRESH_MS - 1_000);
    expect(mockLedger.reads).toEqual([]);

    await advance(1_000);
    expect(readSinceCleared()).toEqual(oneRound);
    expect(detailsRefresher()).not.toBe(details);
    // The page itself is not read again: only what it shows.
    expect(countOf("cluster")).toBe(0);
  });

  test("hidden for ten minutes it reads nothing at all; shown again, exactly one round at once, then on its interval", async () => {
    await mount();
    const details: string = detailsRefresher();

    await advance(10_000);
    await setTabVisibility("hidden");
    await advance(10 * 60_000);

    expect(mockLedger.reads).toEqual([]);
    expect(detailsRefresher()).toBe(details);

    await setTabVisibility("visible");
    expect(readSinceCleared()).toEqual(oneRound);
    expect(detailsRefresher()).not.toBe(details);

    mockLedger.reads.length = 0;
    await advance(AUTO_REFRESH_MS - 1_000);
    expect(readSinceCleared()).toEqual({
      summary: 0,
      attention: 0,
      warnings: 0,
      topPods: 0,
      nodeMemory: 0,
      gaps: 0,
      aggregates: 0,
    });

    await advance(1_000);
    expect(readSinceCleared()).toEqual(oneRound);
  });

  test("a round slower than the interval is never overlapped: the ticks while it runs read nothing, the one after it lands reads again", async () => {
    await mount();
    mockLedger.holdAggregates = true;

    // 12:00:30: the round starts; its analytics are slow to answer.
    await advance(AUTO_REFRESH_MS);
    expect(readSinceCleared().summary).toBe(1);
    expect(mockLedger.held.length).toBeGreaterThan(0);
    mockLedger.reads.length = 0;

    // Three ticks while it runs: not a read among them.
    await advance(3 * AUTO_REFRESH_MS);
    expect(mockLedger.reads).toEqual([]);

    // It lands, between two ticks...
    mockLedger.holdAggregates = false;
    for (const answer of mockLedger.held.splice(0)) {
      answer();
    }
    await flush();
    mockLedger.reads.length = 0;

    // ...and the next tick reads one round, not the three it skipped.
    await advance(AUTO_REFRESH_MS);
    expect(readSinceCleared()).toEqual(oneRound);
  });

  test("Refresh reads one round at once, whatever the timer is doing", async () => {
    await mount();
    const details: string = detailsRefresher();

    await advance(5_000);
    fireEvent.click(screen.getByText("Refresh now"));
    await flush();

    expect(readSinceCleared()).toEqual(oneRound);
    expect(detailsRefresher()).not.toBe(details);
  });
});

describe("the Kubernetes cluster overview's interval, as the person chose it", () => {
  test("is 30 seconds when they never chose one", async () => {
    await mount();

    expect(shownInterval()).toBe("30s");
  });

  test("is read from the page's own name: on a remembered 10 seconds a round comes every 10", async () => {
    window.localStorage.setItem(STORAGE_KEY, "10s");
    await mount();

    expect(shownInterval()).toBe("10s");
    await advance(10_000);
    expect(readSinceCleared()).toEqual(oneRound);
  });

  test("a new pick is kept under the page's name and times the next round", async () => {
    await mount();

    fireEvent.click(screen.getByText("Every minute"));
    await flush();

    expect(window.localStorage.getItem(STORAGE_KEY)).toBe("1m");
    expect(shownInterval()).toBe("1m");

    await advance(AUTO_REFRESH_MS);
    expect(mockLedger.reads).toEqual([]);
    await advance(AUTO_REFRESH_MS);
    expect(readSinceCleared()).toEqual(oneRound);
  });

  test("Off reads nothing more, for as long as the page is open", async () => {
    await mount();

    fireEvent.click(screen.getByText("Off"));
    await flush();
    expect(window.localStorage.getItem(STORAGE_KEY)).toBe("off");

    await advance(60 * 60_000);
    expect(mockLedger.reads).toEqual([]);
  });
});
